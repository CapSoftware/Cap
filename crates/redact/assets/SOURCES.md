# Sources

- `gitleaks-rules.json`: the rules of [gitleaks](https://github.com/gitleaks/gitleaks) `config/gitleaks.toml` at commit 5f6ec56cfa6f, converted to JSON (id, regex, keywords, entropy, secret group, allowlists). MIT licence, see `gitleaks-LICENSE`.
- `first-names.txt`, `first-names-ambiguous.txt`: given names from the US Social Security Administration baby names and the 1990 US Census (public domain) and Wikidata given-name labels (CC0).
- `last-names.txt`: the 20,000 most common surnames of the 1990 US Census (public domain).
- `face-detector.onnx`, `face-detector.json`: a face detector for Cap, trained from scratch at step 96000 of training commit 3352ae658d6317a45153ba289b98bb6d984a4a25. It uses no YuNet weights and no WIDER FACE data. The network code and box loss come from [YuNet.train](https://github.com/ShiqiYu/YuNet.train) at commit 3e238d4f3653cfcc0e17ec8f744146a845967a00, BSD 3-Clause licence, see `yunet-LICENSE`. The training data:
  - photos from the [Open Images V7](https://storage.googleapis.com/openimages/web/index.html) train set, listed as CC BY 2.0 by Open Images, with its box annotations (CC BY 4.0)
  - generated pages that use the same photos, with the fonts and icons Lato, Poppins, Fira Sans, Fira Mono, PT Sans, Font Awesome 4.7 and Noto Color Emoji (SIL Open Font License 1.1)
