<p align="center">
  <img src="assets/icon/folio.svg" width="84" height="84" alt="FFPDF">
</p>

<h1 align="center">FFPDF</h1>

<p align="center">
  <strong>A fast, minimalist, open-source PDF reader, editor &amp; annotator in Rust</strong>
</p>

<p align="center">
  <a href="README.md">简体中文</a> ·
  <strong>English</strong> ·
  <a href="https://hihaoer.github.io/FFPDF/?lang=en">Website</a> ·
  <a href="https://github.com/hihaoer/FFPDF/releases/latest">Releases</a>
</p>

---

FFPDF is built with Rust, [PDFium](https://pdfium.googlesource.com/pdfium/), and [Iced](https://iced.rs) — designed for **fast reading, clean page editing, lossless native PDF vector annotations &amp; notes, and a distraction-free desktop experience**. Local-first, zero ads, MIT licensed.

<p align="center">
  <img src="docs/assets/ffpdf-light.png" alt="FFPDF Light Theme" width="49%">
  <img src="docs/assets/ffpdf-dark.png" alt="FFPDF Dark Theme" width="49%">
</p>

## Highlights

- **Fast rendering & multi-tab workflow:** PDFium engine with virtualized rendering and whole-page tile slicing; lazy multi-tab loading, collapsible overflow dropdown, and drag reordering.
- **Native vector annotations & math:** Highlights, lossless text recoloring, underlines, strikethrough, squiggly, pen, lines, arrows, shapes, polygons, curves, text boxes, callout bubbles, margin notes, and Acrobat-style sticky notes — with pure-Rust **Markdown & LaTeX** rendering saved losslessly into standard PDFs.
- **Internal link jumps & bookmarks:** Turn selected text into cross-page hyperlink jumps, navigate with a persistent bottom-right Back/Forward history capsule, and manage bookmarks with inline rename, drag reorder, and one-click Expand All / Collapse All.
- **Page editing & PDF utilities:** Single-page, two-page, and organizer grid modes with reorder, rotate, crop, page expand, blank-page insert, and batch delete; built-in local **PDF unlock & signature/restriction removal**.
- **Export & compression:** Export to Markdown (including CLI `--export-markdown`), JPG, and PNG, or compress PDFs losslessly / as rasterized copies.
- **Tuned reading feel:** Light / Dark / System themes, switchable **Smooth (spring inertia)** and **Standard (immediate)** scrolling modes, `Tab` immersive mode, and `F5` fullscreen presentation.

## Download

Grab the latest `FFPDF_v*_win64.zip` from [GitHub Releases](https://github.com/hihaoer/FFPDF/releases/latest), extract it, and run `FFPDF.exe` (keep `pdfium.dll` beside it).

## Key Shortcuts

| Action | Shortcut |
|---|---|
| Open / Close tab | `Ctrl+O` / `Ctrl+W` |
| Save / Save As | `Ctrl+S` / `Ctrl+Shift+S` |
| Undo / Redo | `Ctrl+Z` / `Ctrl+Y` |
| Find / Next / Previous | `Ctrl+F` / `Enter` / `Shift+Enter` |
| Zoom In / Out / Reset | `Ctrl++` / `Ctrl+-` / `Ctrl+0` |
| Fit Width / Fit Page | `Ctrl+1` / `Ctrl+2` |
| Toggle sidebar | `Ctrl+B` |
| Immersive / Presentation | `Tab` / `F5` (`Esc` to exit) |
| Jump History Back / Forward | `Alt+←` / `Alt+→` or mouse side buttons |

## Build from Source

Toolchain is pinned in `rust-toolchain.toml`:

```powershell
pwsh -File scripts/fetch-pdfium.ps1
cargo test --locked -- --test-threads=1
pwsh -File scripts/build-windows.ps1
```

## License & Credits

Released under the [MIT License](LICENSE).

Built upon [Folio](https://github.com/Dethon/folio) and [Folio Flow](https://github.com/kelsoz/Folio-Flow), powered by PDFium, [bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries), [pdfium-render](https://github.com/ajrcarey/pdfium-render), Iced, and [Lucide](https://lucide.dev) icons.
