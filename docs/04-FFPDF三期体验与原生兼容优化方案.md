# FFPDF 三期体验优化、原生 PDF 注释重构与极致性能方案

## 1. 目标与开发原则

本次三期迭代针对实机测试反馈的 13 项问题与优化建议，严格遵循以下工程准则：
- **极致速度与流畅**：杜绝冗余全文件序列化与光栅化开销，渲染、拖拽、保存全链路保持低延迟、零卡顿。
- **真正通用兼容**：按 ISO 32000-1 PDF 规范生成纯矢量原生标准注释，确保文本与其他图形在主流第三方 PDF 软件（Acrobat / WPS / 福昕 / Edge / Preview）中可查看、可编辑、可单删。
- **KISS 原则**：复用现有弹窗、选页器、主题与撤销栈架构，改动克制、清晰、可维护。

---

## 2. 分模块技术方案

### 模块 A：界面缺陷修复、命名统一与工具栏精简
1. **「更多颜色」展开态黑底黑字修复**（`src/annotation/color.rs`）
   - 展开时采用柔和浅高亮底色 `palette.accent_soft`（而非实心深色 `palette.accent`），文字与箭头清晰可读；兼顾浅色与深色主题。
2. **批注拖动时弯曲锚点跟随整体变动**（`src/annotation/model.rs`）
   - `Annotation::map_norm_points` 中 `Shape::MarginNote` 分支将 `control_points` 随 `box_a`/`box_b` 同步平移，使拖动批注文本框时整条引线与锚点联动移动（基于 `ActiveDrag::Move` 原始快照无累积漂移）。
3. **统一命名「批注」**（`src/annotation/tool.rs`、`src/annotation/ui.rs`）
   - `ToolId::Bubble` 中文标签统一为 `批注`（英文 `Note`），右键批注与气泡批注属性栏标题均显示「批注」。
4. **重绘曲线图标**（`assets/icons/curve.svg`）
   - 改为高辨识度的 S 形平滑贝塞尔曲线 + 明显端锚点及控制柄样式，在 16px 工具栏尺寸下清晰直观。
5. **工具栏精简**
   - 移除右侧标注栏中的**手形工具**（保留顶部栏手形工具及标注栏「缩放」工具）；
   - 移除顶部中间栏中的**删除页面**图标，并同步更新 `read_tools_width_at` 宽度计算与相关单元测试。
6. **主页面空白处右键菜单**（`src/ui/context_menu.rs`、`src/app/update/input.rs`）
   - 在阅读器页面空白处右键弹出简洁菜单，提供**「适合宽度」**、**「适合页面」**快捷切换。

### 模块 B：FFPDF 专属应用图标重绘
- 视觉风格：**浅陶瓷圆角卡片 + 深墨蓝几何「FF」书页折角 + 经典 PDF 朱红点缀**，在 Windows 浅/深色任务栏、桌面与 macOS Dock 上均有极高辨识度。
- 同步产出：
  - `assets/icon/folio-macos.svg`（1024×1024 矢量源图，供关于页与 macOS 打包）；
  - `assets/icon/folio.ico`（包含 16/24/32/48/64/128/256 多分辨率 PNG/BMP 帧，无锯齿锐利呈现）；
  - `assets/icon/folio.png`（256×256 窗口标题栏与任务栏运行时图标）。

### 模块 C：左侧栏底部改造与书签大纲全面增强
1. **左侧栏底部工具栏**（`src/ui/sidebar.rs`、`src/ui/dialog.rs`）
   - 页码框两侧新增 `<` / `>` 上一页、下一页翻页按钮；
   - 底部删除按钮改为**「删除多页」**，弹出选页弹窗（复用导出选页网格 + 页码范围输入 `1-3, 5` + 全选/反选/奇偶页，自动校验至少保留 1 页）；
   - 底部插入按钮改为**「插入空白页」**弹窗，支持设置插入位置（当前页前/当前页后/文档开头/文档末尾/指定页后）、插入页数（1~99）与纸张尺寸（匹配当前页 / A4 竖向 / A4 横向 / Letter）。
2. **书签大纲增强与拖拽 Bug 根治**（`src/ui/sidebar.rs`、`src/app/update/input.rs`、`src/app/update/mod.rs`）
   - **同页位置智能插入**：比较已有同页书签的 `top` 垂直坐标，将新书签精准插入到同页内对应上下位置；「添加当前页书签」自动采集当前视口顶部在页面中的位置；
   - **添加后自动定位**：添加书签后自动展开并切换至左侧书签栏，高亮新书签并平滑/即时滚动到可视区域中央；
   - **彻底修复拖拽调序**：修复 `OutlineRowInteractive` 在 `scrollable` 内混用未平移窗口坐标与滚动平移坐标导致的命中失灵问题，外层由禁用态 `button` 改为轻量容器，解除同页限制，支持在整个书签列表内任意拖动排序，并修正滚动画布内右键菜单弹出坐标。

### 模块 D：真正通用的纯矢量 PDF 原生注释与极致性能优化
1. **彻底重构保存与注释写入管线**（`src/annotation/pdf_sync.rs`、`src/engine/worker/document.rs`）
   - 废弃“PDFium 盖 216 DPI 位图章 → 改 `/Subtype` → 回灌 PDFium 二次保存”的旧路线；
   - 改为**保存出口单次 `lopdf` 直写管线**（将原生注释注入、无损附件索引与 `/Outlines` 书签写入合并在同一个 `lopdf::Document` 内存实例中一步落盘，消除 3 次多余整文件读写与所有图形光栅化）：
     - **文本 / 批注 / 气泡批注（`/FreeText`）**：
       - 在文档 `/Catalog` 自动补全标准 `/AcroForm << /DR << /Font << /Helv ... /STSong ... >> >> /DA (/Helv 12 Tf 0 g) >>`；
       - 注释字典包含标准 `/Subtype /FreeText`、`/P`（页间接引用）、`/IT`（`/FreeText` 或 `/FreeTextCallout`）、`/Contents`（UTF-16BE）、`/RC`（XHTML 富文本）、`/DS`（CSS 样式）、`/DA`、`/BS`、`/C`、`/F 4`（完全无锁），清除所有图章残留字段；
       - 生成**纯 PDF 矢量文本 `/AP` 外观流**（纯西文用 `/Helv`，含中文用标准 Adobe-GB1 `UniGB-UTF16-H` CIDFont `/STSong`，零大体积字库嵌入），外部阅读器既可清晰显示又可直接双击编辑文本与样式。
     - **高亮 / 下划线 / 波浪线 / 删除线**：标准 `/Highlight`、`/Underline`、`/Squiggly`、`/StrikeOut` + `/QuadPoints` + 纯矢量 `/AP`（高亮带 `/BM /Multiply` 正片叠底混合模式）。
     - **普通矩形 / 椭圆 / 直线 / 箭头 / 多边形 / 折线 / 自由画笔**：标准 `/Square`、`/Circle`、`/Line`（含 `/LE`）、`/Polygon`、`/PolyLine`、`/Ink` + `/BS` 线宽虚线 + `/C`/`/IC`/`/CA` + 纯矢量路径 `/AP`。
     - **富样式图形（波浪框 / 弯曲直线与箭头 / 平滑闭合曲线）**：独立无锁原生注释 + 纯矢量贝塞尔 `/AP`；仅 `Shape::Image` 写入 RGB+SMask 图片 XObject。
2. **极致流畅性能专项优化**
   - 合并保存管线，保存速度提升数倍至数十倍；
   - 打开 PDF 时直接复读原始文件字节流解析原生 `/NM` 与 `/Contents`，消除多余的 `document.save_to_bytes()` 全文件内存转存；
   - 缓存系统字体枚举结果，避免文本标注界面每帧重复扫描字体列表。

---

## 3. 验收标准
- `cargo clippy --all-targets -- -D warnings` 零警告；
- `cargo test` 全部通过（含新增的原生 `/FreeText` 可编辑字段与 `/AcroForm /DR` 校验、书签同页 `top` 插入与全列表拖拽排序、批注锚点跟随平移、多页删除/插入空白页等单元测试）；
- `cargo build --release` 成功产出带新 `.ico` 图标的 `target/release/ffpdf.exe`。
