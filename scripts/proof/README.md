# Proof tools

Prove a desktop change against main from prebuilt release binaries and stored
main baselines, running only the rows the change can affect.

## How to prove a desktop change

1. **Push the change and open the pull request.** Nothing here runs yet: these
   workflows start only on request.
2. **See what to prove.** `python3 scripts/proof/impact.py --pr 1234` lists
   the rows the change can affect, whether timing can change, the machine each
   row needs and the files that pulled each one in. A stacked pull request is
   proved against main, so its rows cover the whole stack.
3. **Start the kit.** Add the `proof-kit` label to the pull request. That
   builds the head (once per set of build inputs, reused when already built)
   and starts `Proof kit`, which asks for its merge base with main to be built
   on main when it has no build yet (a commit on main is only ever fetched from
   a build run on main), waits on a small runner until both builds exist, then
   runs every row on its own hosted Mac at once. The head is rebuilt on each
   push while the label stays; remove and re-add the label to prove the new
   head.
   - Without the label (a pull request whose base branch does not have these
     workflows yet, or any two commits): run
     `python3 scripts/proof/fetch_binaries.py --build-if-missing <sha>` for the
     head and the merge base (a commit on main is dispatched to build on
     main), then dispatch `Proof kit` with `pr=1234`, or push
     these tools to `proof-kit/h<head sha>-b<base sha>-auto` (full 40-character
     shas). Main's baselines are only stored by runs on main; any other run's
     measurements are kept under a `-pr` name and never reused.
4. **Read one table.** The `Report` job's summary merges every row the hosted
   Macs ran: base, head, change and envelope per metric, and one verdict. A
   change that is meant to alter frames dispatches `Proof kit` with
   `expect_change` (for example `export.reference.encoder_input_sha`), and the
   table says so.
5. **A hosted PASS covers the hosted rows only.** The plan (the `Plan` job's
   summary) also lists:
   - mini rows (`playback.gpu-mini`, `recording.mini`: GPU busy on a real
     Apple GPU, the VideoToolbox encoder). Run them with
     `python3 scripts/proof/fanout.py --pr 1234` across free worker minis.
   - "Needs a machine" rows (UI screenshots, Notes devices, lid, Windows GPU,
     no-GPU). The kits do not drive these; run them by hand.

On a worker mini: `python3 scripts/proof/kit.py auto --pr 1234 --machine mini-m4`.

## Pieces

| Piece | What it does |
|---|---|
| `build-inputs.txt`, `build_key.py` | Key a commit by the git object ids of its source paths plus the version of the build tools in use. Commits with the same key share one build and one baseline. |
| `.github/workflows/prebuilt-binaries.yml` | Builds the release app and CLI once per key, on request only: the `proof-kit` or `prebuilt-all-targets` label (the head), a dispatch on main for a commit on main (the only builds a commit on main is fetched from), or a push to `prebuilt/<name>`. macOS arm64; Windows and Linux with `prebuilt-all-targets`. |
| `fetch_binaries.py REV` | Downloads and verifies the build for any commit (a commit on main only from a build run on main); `--build-if-missing` dispatches a commit on main to build on main, or pushes any other commit with the tools on top to a `prebuilt/auto/<sha>-<time>` branch, and waits for that build; `--await-keys` waits for builds without downloading. |
| `rows.py`, `proof.py` | The standard rows (export, playback, recording) and `baseline` / `compare`. |
| `.github/workflows/proof-baseline.yml` | Stores main's rows and their same-binary noise envelope per key and machine, on dispatch. Kits store the main baselines they measure too. |
| `notes_rows.py` | Reads the scripted-meeting runs (`meetings-reliability.yml`) as Notes rows. |
| `impact-map.json`, `impact.py` | Changed paths to rows. |
| `kit.py`, `.github/workflows/proof-kit.yml` | One command per area. On CI: the `proof-kit` label, dispatch, or push to `proof-kit/<pr>-<area>`. |

## Machines

- Hosted Mac (`blacksmith-macos-15`): export, playback (no GPU counter: the GPU is virtual) and CLI recording rows. The kit workflow runs here. Export, golden and recording rows run the `cap` CLI; playback runs the app.
- Worker mini (`mini-m4`): the same rows plus GPU busy on a real Apple GPU and the VideoToolbox encoder. Clone `CapSoftware/cap-performance-fixtures` to `~/cap-proof/fixtures` once and grant Screen Recording to the terminal; baselines cache in `~/cap-proof/baselines`.
- Rows the kits cannot drive yet (Notes devices, lid, Windows GPU box, no-GPU box) are listed by `impact.py` with the machine they need.

## Reading a report

`SAME` is inside the base's own noise envelope; `REGRESSION` is worse by more than the envelope with most head reps worse; `CHANGED` is an exact result (encoder-input frame hashes, frame counts, golden frames) that differs from main; `INCOMPLETE` means a row, a machine or a measurement that was required did not produce a result, which fails the proof like a regression. Pass `--expect-change export.reference.encoder_input_sha` when a change is meant to alter frames. "base from: stored" used main's stored numbers; "drifted" means the control reps disagreed with them and main was measured again beside the head.
