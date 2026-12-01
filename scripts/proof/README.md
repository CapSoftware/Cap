# Proof tools

Prove a desktop change against main from prebuilt release binaries and stored
main baselines, running only the rows the change can affect.

```
python3 scripts/proof/impact.py --pr 1234          # which rows, on which machine
python3 scripts/proof/kit.py auto --pr 1234 --machine mini-m4
```

| Piece | What it does |
|---|---|
| `build-inputs.txt`, `build_key.py` | Key a commit by the git object ids of its source paths plus the version of the build tools in use. Commits with the same key share one build and one baseline. |
| `.github/workflows/prebuilt-binaries.yml` | Builds the release app and CLI once per key on main pushes and pull requests (macOS arm64; Windows and Linux on the `prebuilt-all-targets` label or dispatch). Push any commit to `prebuilt/<name>` to build it. |
| `fetch_binaries.py REV` | Downloads and verifies the build for any commit; `--build-if-missing` pushes the commit with the tools on top to a `prebuilt/auto/<sha>-<time>` branch and waits for that build (same key as the commit). |
| `rows.py`, `proof.py` | The standard rows (export, playback, recording) and `baseline` / `compare`. |
| `.github/workflows/proof-baseline.yml` | Stores main's rows and their same-binary noise envelope per key and machine, after each main build and nightly. |
| `notes_rows.py` | Reads the scripted-meeting runs (`meetings-reliability.yml`) as Notes rows. |
| `impact-map.json`, `impact.py` | Changed paths to rows. |
| `kit.py`, `.github/workflows/proof-kit.yml` | One command per area. On CI: dispatch, the `proof-kit` label, or push to `proof-kit/<pr>-<area>`. |

## Machines

- Hosted Mac (`blacksmith-macos-15`): export, playback (no GPU counter: the GPU is virtual) and CLI recording rows. The kit workflow runs here.
- Worker mini (`mini-m4`): the same rows plus GPU busy on a real Apple GPU and the VideoToolbox encoder. Clone `CapSoftware/cap-performance-fixtures` to `~/cap-proof/fixtures` once and grant Screen Recording to the terminal; baselines cache in `~/cap-proof/baselines`.
- Rows the kits cannot drive yet (Notes devices, lid, Windows GPU box, no-GPU box) are listed by `impact.py` with the machine they need.

## Reading a report

`SAME` is inside the base's own noise envelope; `REGRESSION` is worse by more than the envelope with most head reps worse; `CHANGED` is an exact result (encoder-input frame hashes, frame counts, golden frames) that differs from main; `INCOMPLETE` means a row, a machine or a measurement that was required did not produce a result, which fails the proof like a regression. Pass `--expect-change export.reference.encoder_input_sha` when a change is meant to alter frames. "base from: stored" used main's stored numbers; "drifted" means the control reps disagreed with them and main was measured again beside the head.
