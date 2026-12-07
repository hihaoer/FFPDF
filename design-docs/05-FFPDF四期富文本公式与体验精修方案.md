# FFPDF 四期：富文本公式引擎与体验精修方案

> 版本：v1.3（四期方案）  
> 目标：在不引入重型外部运行时（WebView / JS / TeX 二进制）的前提下，保持 FFPDF 绿色双文件分发与 60/120fps 极致流畅，实现 Markdown + LaTeX 原生矢量渲染及 4 项实机体验精修。

---

## 1. 输入文本全面支持 Markdown 与 LaTeX

### 1.1 覆盖范围
- **文本框**（`Shape::Text`：点文本 `TextKind::Point` 与区域文本 `TextKind::Area`）
- **批注卡片**（`Shape::MarginNote`）
- **气泡批注**（`Shape::Bubble`，同时向后兼容原有 `[标签]` / `[[重点]]` 胶囊语法）

### 1.2 架构设计（纯 Rust 零外部依赖 + LRU 缓存）
- 新建模块 `src/annotation/rich_text.rs`，提供统一的解析、布局、测量、画布绘制、离屏光栅化与 PDF 矢量绘制管线：
  1. **快速通道**：当文本不包含 Markdown/LaTeX 语法特征时直接走极速普通文本通道，零额外开销且与既有外观完全一致。
  2. **编辑态 vs 展示态**：
     - 进入内联 `text_editor` 编辑时，编辑原始 Markdown/LaTeX 源码，原生中文 IME、撤销/重做、复制/粘贴 100% 无损。
     - 确认/失焦后即时渲染为高精度富文本与矢量数学公式；排版结果存入 `LruCache`（按内容、字号、字体、最大宽度、主题/颜色量化缓存），每帧零重复解析与零重复字形塑形。
  3. **支持的 Markdown 语法**：
     - 标题：`#` / `##` / `###`（分级字号 + 粗体）
     - 行内样式：`**粗体**`、`*斜体*`、`***粗斜体***`、`~~删除线~~`、`` `行内代码` ``（圆角浅底胶囊 + 等宽字体）
     - 块级结构：无序列表 `- ` / `* `、有序列表 `1. `、引用块 `> `（左侧竖线 + 柔和文字色）、分割线 `---`、多行代码块 ```` ```...``` ````（圆角底框 + 等宽字体）
  4. **支持的 LaTeX 数学公式语法**：
     - 行内公式 `$...$` 与居中公式块 `$$...$$`
     - 递归二维数学盒模型 `MathBox { width, ascent, descent, ops }`：
       - 分式 `\frac{a}{b}`（分子分母居中 + 矢量水平分数线 + 自动缩号）
       - 根号 `\sqrt{x}` 与 `\sqrt[n]{x}`（真实矢量根号折线与顶横线）
       - 上下标 `x^2`、`x_{i+1}`、`x_i^2`（精准上下偏移 + 缩号）
       - 大型运算符 `\sum`、`\prod`、`\int`、`\iint`、`\oint`、`\lim`、`\max`、`\min`（支持上下限排布）
       - 自动伸缩定界符 `\left( ... \right)`、`[...]`、`\{...\}`、`|...|`
       - 常用环境：`\begin{pmatrix/bmatrix/vmatrix/cases/aligned}`
       - 修饰与字体：`\hat`、`\bar` / `\overline`、`\vec`、`\tilde`、`\dot`、`\text`、`\mathrm`、`\mathbf`、`\mathbb`
       - 120+ 高频希腊字母与数学符号（标准 Unicode 直出）
  5. **全链路统一输出**：
     - 实时画布（`render.rs`）
     - 图片导出 / 打印光栅化（`rasterize.rs`）
     - 原生 PDF 导出（`pdf_sync.rs`：`/FreeText /Contents` 保留原始源码以便其他软件编辑与 FFPDF 回读，`/AP` 外观流中纯矢量绘制背景胶囊、引用条、分数线、根号、删除线与分段排版文字）

---

## 2. ICO 图标加入小字「PDF」（样式 3）
- 基于已选定的样式 B（雪白陶瓷底卡 + 浅樱粉折角纸 + 柔和朱红「FF」），将左上角装饰红胶囊升级为反白纯矢量「PDF」小徽标（无系统字体依赖），大号「FF」位置与气势保持原样。
- 同步更新 `assets/icon/folio.svg`、`assets/icon/folio-macos.svg`，通过 `cargo run --example make-icon` 重新生成 8 档分辨率 `folio.ico`、`folio.png` 与 `installer/welcome.bmp`。

---

## 3. 裁切界面底色加深
- `src/ui/crop.rs` 底部操作栏由高透明 `theme::capsule` 改为高不透明实底 `theme::solid_capsule`（与页面加宽栏保持视觉一致），同时将裁切区外暗遮罩从 `0.45` 加深至 `0.56`，确保白色 PDF 页面上清晰醒目。

---

## 4. 选中文字浅蓝区域与多行高亮上下两排零重叠
- **选区层**（`src/engine/text.rs` -> `PageText::rects`）：对水平区间有交集的上下相邻行矩形，当 `prev.y1 > next.y0 - min_gap` 时按两行交界中线裁平并保留干净微缝，消除 PDFium `loose_bounds()` 导致的相邻行垂直重叠。
- **高亮层**（`src/annotation/paths.rs`）：新增 `deoverlap_highlight_rects`，去掉 `highlight_quad_screen` 对多行高亮盲目上下外扩导致的叠色横带，统一应用于 `render.rs`、`rasterize.rs` 与 `pdf_sync.rs` 的 `Shape::Highlight` 和 `Shape::MarginNote`。

---

## 5. 添加批注右侧落位优化与设置开关
- **默认模式（首次空白页加宽，右侧有元素或已加宽绝不二次加宽）**：
  - 仅在页面尚未加宽（`crop.x1 <= 1.01` 且无 `saved_margin_split`）且页面右侧区域不存在既有元素（批注/文本框/图形等）时，首次右键「添加批注」自动加宽一次右侧批注区；
  - 若页面已经加宽过（无论手动加宽 25% 还是拖出加宽）或右侧区域已有元素，则**绝不再触发自动加宽**，直接在默认右侧槽位落位（固定合理宽度、不再被已拉宽的页面撑大、不再因重叠而自动移走——允许重叠）；
  - 唯有用户**手动拖动文本框超出页面右边缘**时，才触发 `maybe_expand_page_for_overflow_annotation` 按需加宽。
- **设置项新增切换开关**：
  - 在「设置 -> 标注与页面」中增加「添加批注时自动加宽页面」模式切换（开启 = 首次空白页自动加宽右侧一次；关闭 = 永不自动加宽，直接叠放在页面右侧，仅手动拖动超出或手动页面加宽时加宽），支持持久化保存。
