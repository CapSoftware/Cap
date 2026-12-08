#!/usr/bin/env bash
# Installs Ubuntu packages on GitHub-hosted runners without getting stuck on a
# slow mirror.
#
# GitHub's hosted Ubuntu runners read their mirrors from
# /etc/apt/apt-mirrors.txt, and apt's mirror method only moves to the next
# mirror on an error, never on a slow one. On some days one official mirror
# serves package files at tens of kB/s to a whole region of runners, and a
# 135 MB install then takes longer than the job. So this script:
#   1. times a short download from each candidate mirror and lists the fastest
#      first (every candidate is an official Ubuntu archive, so the indexes and
#      the packages they resolve to are the same);
#   2. downloads the packages with a time limit, and when a mirror stalls,
#      moves it to the end of the list and downloads the rest from the next;
#   3. installs from the downloaded files.
# Blacksmith runners read /etc/apt/blacksmith-ubuntu-mirrors.txt instead, in
# the same format, so that list is ranked there. Runners with neither list keep
# their own mirrors and only get the time limits.
#
# Usage: apt-install.sh <package>...
# APT_INSTALL_RECOMMENDS=1 also installs recommended packages, like a plain
# `apt-get install`.
set -euo pipefail

mirrors=/etc/apt/apt-mirrors.txt
# Blacksmith's image points apt at its own mirror list (same format); rank and
# demote in the list apt actually reads there.
if [ -f /etc/apt/blacksmith-ubuntu-mirrors.txt ]; then
	mirrors=/etc/apt/blacksmith-ubuntu-mirrors.txt
fi
# A file in the release pocket, which never changes or goes away.
probe_path=pool/main/l/llvm-toolchain-18/libllvm18_18.1.3-1_amd64.deb
attempt_seconds=${APT_ATTEMPT_SECONDS:-300}

# Replaces the mirror list only with a non-empty list of http(s) mirror URLs,
# written to a temporary file and renamed into place, so apt never sees an
# empty, partial or malformed list. Anything else leaves the list untouched.
write_mirrors() {
	local priority=1 mirror tmp
	[ "$#" -gt 0 ] || return 0
	for mirror in "$@"; do
		if [[ ! "$mirror" =~ ^https?://[^[:space:]]+$ ]]; then
			echo "::warning::not rewriting $mirrors: unexpected mirror '$mirror'"
			return 0
		fi
	done
	tmp=$(mktemp) || return 0
	local written=0
	for mirror in "$@"; do
		printf '%s\tpriority:%d\n' "$mirror" "$priority" >>"$tmp" || break
		priority=$((priority + 1))
		written=$((written + 1))
	done
	# Every line must have been written in full, or the list stays as it was.
	if [ "$written" -ne "$#" ] || [ "$(wc -l <"$tmp" 2>/dev/null || echo 0)" -ne "$#" ]; then
		rm -f "$tmp"
		echo "::warning::could not write a new mirror list; keeping $mirrors as it was"
		return 0
	fi
	if sudo install -m 644 "$tmp" "$mirrors.new" && sudo mv -f "$mirrors.new" "$mirrors"; then
		rm -f "$tmp"
	else
		sudo rm -f "$mirrors.new" || true
		rm -f "$tmp"
		echo "::warning::could not rewrite $mirrors; keeping it as it was"
	fi
}

rank_mirrors() {
	local -a candidates=() ranked=()
	local mirror host seen=" " code speed
	while read -r mirror _; do
		if [ -n "$mirror" ]; then
			candidates+=("${mirror%/}/")
		fi
	done <"$mirrors"
	# A list that could not be read gives nothing to rank: keep it as it is.
	if [ "${#candidates[@]}" -eq 0 ]; then
		return 0
	fi
	candidates+=(http://archive.ubuntu.com/ubuntu/ http://azure.archive.ubuntu.com/ubuntu/)

	local results
	results=$(mktemp)
	for mirror in "${candidates[@]}"; do
		host=${mirror#*://}
		host=${host%%/*}
		if [[ "$seen" == *" $host "* ]]; then
			continue
		fi
		seen="$seen$host "
		# A transfer cut off by --max-time still reports its speed; an error
		# page does not count, however fast it came back.
		read -r code speed < <(curl -s -o /dev/null -r 0-8388607 --connect-timeout 3 --max-time 4 \
			-w '%{http_code} %{speed_download}\n' "$mirror$probe_path" || true) || true
		case "${code:-}" in
		200 | 206) speed=${speed%%.*} ;;
		*) speed=0 ;;
		esac
		echo "apt mirror $mirror: $((${speed:-0} / 1024)) kB/s"
		echo "${speed:-0} $mirror" >>"$results"
	done
	# A stable sort keeps the list's own order between equal speeds.
	mapfile -t ranked < <(sort -s -k1,1nr "$results" | awk '{print $2}')
	local best
	best=$(sort -k1,1nr "$results" | awk 'NR == 1 {print $1}')
	rm -f "$results"
	# No mirror answered the probe: nothing to rank by, keep the list as it is.
	if [ "${best:-0}" -gt 0 ] && [ "${#ranked[@]}" -gt 0 ]; then
		write_mirrors "${ranked[@]}"
	fi
}

demote_first_mirror() {
	local -a list=()
	local mirror
	while read -r mirror _; do
		if [ -n "$mirror" ]; then
			list+=("$mirror")
		fi
	done <"$mirrors"
	[ "${#list[@]}" -gt 1 ] || return 0
	echo "::warning::apt stalled on ${list[0]} for ${attempt_seconds}s; moving it to the end of the mirror list"
	write_mirrors "${list[@]:1}" "${list[0]}"
}

# Runs an apt-get command that only downloads, giving each mirror
# $attempt_seconds before moving on. Files already downloaded are kept, so a
# retry only fetches what is missing.
fetch() {
	local status
	for _ in 1 2 3; do
		status=0
		sudo timeout "$attempt_seconds" apt-get "$@" || status=$?
		[ "$status" -eq 0 ] && return 0
		if [ "$status" -ne 124 ] || [ ! -f "$mirrors" ]; then
			[ "$status" -eq 124 ] && echo "::error::apt-get $1 took longer than ${attempt_seconds}s"
			return "$status"
		fi
		demote_first_mirror
	done
	echo "::error::apt-get $1 stalled on every mirror"
	return 1
}

if [ -f "$mirrors" ]; then
	rank_mirrors || echo "::warning::could not rank the apt mirrors; keeping $mirrors as it was"
	echo "apt mirror order:"
	cat "$mirrors" || true
fi

# Another apt or dpkg already running would hold the lock or the disk; show it.
others=$(ps -eo pid,etimes,args | grep -E '[a]pt-get|[a]pt\.systemd|[d]pkg|[u]nattended-upgr' || true)
if [ -n "$others" ]; then
	echo "apt/dpkg already running (pid, seconds, command):"
	echo "$others"
fi

fetch update
recommends=--no-install-recommends
if [ "${APT_INSTALL_RECOMMENDS:-}" = 1 ]; then
	recommends=--install-recommends
fi
fetch install -y "$recommends" --download-only "$@"
# Everything is downloaded, so this only unpacks and configures. It must not be
# interrupted, or dpkg is left half-configured.
# needrestart would restart or query the runner's services after installing;
# a CI runner needs none of that.
sudo env NEEDRESTART_SUSPEND=1 apt-get install -y "$recommends" "$@"
