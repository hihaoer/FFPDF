<p align="center">
  <img src="assets/icon/folio.svg" width="84" height="84" alt="FFPDF">
</p>

<h1 align="center">FFPDF</h1>

<p align="center">
  <strong>轻快、纯粹、开源的 Rust PDF 阅读、编辑与批注工具</strong>
</p>

<p align="center">
  <strong>简体中文</strong> ·
  <a href="README.en.md">English</a> ·
  <a href="https://hihaoer.github.io/FFPDF/">项目主页</a> ·
  <a href="https://github.com/hihaoer/FFPDF/releases/latest">下载发布</a>
</p>

---

FFPDF 基于 Rust、[PDFium](https://pdfium.googlesource.com/pdfium/) 与 [Iced](https://iced.rs) 构建，专注于**极速阅读、文档页面编辑、原生矢量标注与编辑批注**，提供清爽无打扰的桌面体验。本地运行，零广告，MIT 开源。

<p align="center">
  <img src="docs/assets/ffpdf-light.png" alt="FFPDF 亮色界面" width="49%">
  <img src="docs/assets/ffpdf-dark.png" alt="FFPDF 深色界面" width="49%">
</p>

## 核心特性

- **极速渲染与多标签**：PDFium 同源引擎 + 视口虚拟化与整页切片缓存；支持多标签懒加载、标签上限下拉折叠与拖拽排序。
- **原生矢量标注与公式**：提供高亮、选中文字改色、下划线、删除线、波浪线、画笔、直线、箭头、矩形、椭圆、多边形、曲线、文本框、气泡、页边批注与折叠附注；内置纯 Rust **Markdown & LaTeX** 渲染，保存时无损写入标准 PDF，兼容主流阅读器。
- **跨页跳转与书签管理**：支持划选文字添加纯蓝文档内链接跳转，右下角常驻返回/前进历史导航；支持书签增删改、拖拽排序及一键展开/收起全部书签。
- **页面编排与实用工具**：单页 / 双页 / 页面编排视图自由切换，支持排序、旋转、裁剪、扩页、插入空白页与删除多页；内置纯本地 **PDF 解密、解除权限限制与移除数字签名锁**。
- **导出与压缩**：支持导出 Markdown（含命令行 `--export-markdown`）、JPG、PNG，以及无损整理或纯图 PDF 压缩。
- **顺手的阅读细节**：支持亮色 / 深色 / 跟随系统主题，提供**缓动平滑**与**常规直接**两种页面滑动手感自由切换，支持 `Tab` 沉浸模式与 `F5` 全屏放映。

## 下载与使用

前往 [GitHub Releases](https://github.com/hihaoer/FFPDF/releases/latest) 下载最新的 `FFPDF_v*_win64.zip`，解压后直接运行 `FFPDF.exe`（保留同目录的 `pdfium.dll`）。

也可在「设置 → 默认 PDF 阅读器」中一键注册为系统默认 PDF 打开方式。

## 常用快捷键

| 操作 | 快捷键 |
|---|---|
| 打开 / 关闭标签页 | `Ctrl+O` / `Ctrl+W` |
| 保存 / 另存为 | `Ctrl+S` / `Ctrl+Shift+S` |
| 撤销 / 重做 | `Ctrl+Z` / `Ctrl+Y` |
| 搜索 / 下一个 / 上一个 | `Ctrl+F` / `Enter` / `Shift+Enter` |
| 放大 / 缩小 / 原始大小 | `Ctrl++` / `Ctrl+-` / `Ctrl+0` |
| 适合宽度 / 适合整页 | `Ctrl+1` / `Ctrl+2` |
| 展开或收起侧边栏 | `Ctrl+B` |
| 沉浸模式 / 全屏放映 | `Tab` / `F5`（`Esc` 退出） |
| 导航历史返回 / 前进 | `Alt+←` / `Alt+→` 或鼠标侧键 |

## 本地构建

环境依赖由 `rust-toolchain.toml` 指定（Windows 推荐使用 PowerShell）：

```powershell
pwsh -File scripts/fetch-pdfium.ps1
cargo test --locked -- --test-threads=1
pwsh -File scripts/build-windows.ps1
```

## 开源许可与致谢

本项目采用 [MIT 许可证](LICENSE) 开源。

基于 [Folio](https://github.com/Dethon/folio) 与 [Folio Flow](https://github.com/kelsoz/Folio-Flow) 演进开发，感谢 PDFium、[bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries)、[pdfium-render](https://github.com/ajrcarey/pdfium-render)、Iced 与 [Lucide](https://lucide.dev) 图标。
