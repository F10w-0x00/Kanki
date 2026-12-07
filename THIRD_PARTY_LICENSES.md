# Third-Party Licenses & Notices

Kanki (`AGPL-3.0-or-later`) builds on and redistributes the following open-source
software and font components. Verbatim copies of the required upstream license
texts are bundled at the paths listed below.

| Component | Version / Pin | Copyright | License | Bundled License Text |
| :--- | :--- | :--- | :--- | :--- |
| **Anki (`anki/rslib`, `anki_proto`)** | `25.09.2` (`3890e12c`) | Ankitects Pty Ltd & contributors | `AGPL-3.0-or-later` (portions `BSD-3-Clause`) | [`LICENSE`](LICENSE), [`anki/LICENSE`](anki/LICENSE) |
| **MathJax** | `2.7.9` | Copyright (c) 2009-2018 The MathJax Consortium | `Apache-2.0` | [`views/mathjax/LICENSE`](views/mathjax/LICENSE) |
| **MathJax TeX WOFF Fonts** (22 files) | `2.7.9` | Copyright (c) 2009-2010 Design Science, Inc. (`<https://www.mathjax.org>`) | `SIL OFL 1.1` (RFNs: `MathJax_AMS`, `MathJax_Caligraphic`, `MathJax_Fraktur`, `MathJax_Main`, `MathJax_Math`, `MathJax_SansSerif`, `MathJax_Script`, `MathJax_Size1`–`MathJax_Size4`, `MathJax_Typewriter`) | [`views/mathjax/fonts/OFL.txt`](views/mathjax/fonts/OFL.txt) |
| **IBM Plex Sans & IBM Plex Mono** (5 static `.ttf` files) | Static TTF cuts | Copyright (c) 2017 IBM Corp. | `SIL OFL 1.1` (RFN: `"Plex"`) | [`views/fonts/ibm-plex/OFL.txt`](views/fonts/ibm-plex/OFL.txt) |
| **Rust & Node Build/Test Dependencies** | Pinned in `Cargo.lock` & `package-lock.json` | Respective crate/package authors | `MIT` / `Apache-2.0` / `BSD` / `ISC` / `MPL-2.0` (compatible with `AGPL-3.0-or-later`) | Standard crate/npm manifests |

## Note on Private Local User Fonts

Kanki optionally loads user-supplied fonts placed locally on the user's own
Kindle inside `/mnt/us/extensions/kanki/user_fonts/` (or referenced via
`config.ini` `font_*_path` keys). Those paths are excluded via `.gitignore` and
**no proprietary fonts are distributed with Kanki**.
