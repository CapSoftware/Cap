#!/bin/sh
# apt-get install inside an Ubuntu container: from the image's own sources
# first, and from the Azure mirror (which also carries the -security pocket)
# when archive.ubuntu.com or security.ubuntu.com does not answer.
# Usage: apt-install.sh [--no-update] <apt-get install arguments...>
set -u
mirror=http://azure.archive.ubuntu.com/ubuntu
update=yes
if [ "${1:-}" = --no-update ]; then
  update=no
  shift
fi

fetch() {
  opts=$1
  shift
  if [ "$update" = yes ]; then
    # shellcheck disable=SC2086
    apt-get $opts --error-on=any update || return
  fi
  # shellcheck disable=SC2086
  apt-get $opts install -y "$@"
}

fetch "-o Acquire::Retries=1 -o Acquire::http::Timeout=10" "$@" && exit 0
echo "apt-install: the Ubuntu archive failed, falling back to $mirror" | tee -a /var/log/apt-install.log >&2
for list in /etc/apt/sources.list /etc/apt/sources.list.d/ubuntu.sources; do
  [ -f "$list" ] && sed -i -E "s#https?://(archive|security)\.ubuntu\.com/ubuntu#$mirror#g" "$list"
done
update=yes
fetch "-o Acquire::Retries=4" "$@"
