# Folio-Flow 基线代码调研报告

- **调研对象**：[kelsoz/Folio-Flow](https://github.com/kelsoz/Folio-Flow)（`v0.5.0`，本地参考快照位于 `reference/Folio-Flow`，提交 `a1953b50d2917d3c7e4be1dfa5054d71ebd2ad11`）
- **开源协议**：MIT License（基于 [Dethon/folio](https://github.com/Dethon/folio) 重构，允许二次开发与衍生发行，需保留原作者版权与协议声明）
- **调研日期**：2026-12-05

---

## 1. 技术栈与工程规模

| 维度 | 现状 |
|---|---|
| 语言与版本 | 纯 Rust（Edition 2024，`rust-toolchain.toml` 锁定 `1.97.1`，`Cargo.toml` 最低 `1.92`） |
| GUI 与渲染引擎 | `iced 0.14.0`（`wgpu` GPU 加速 + `tiny-skia` 软渲染后备 + `canvas` 矢量绘图）+ `tokio 1` |
| PDF 内核 | `pdfium-render 0.9.4`（绑定 PDFium API `7881`，运行时加载 `pdfium.dll` / `libpdfium.dylib`） |
| 离屏矢量与字体 | `resvg::tiny_skia`（离屏抗锯齿光栅化）+ `cosmic_text`（与前端共享系统字体排版） |
| 序列化与文件弹窗 | `serde` / `serde_json` + `rfd 0.17` + `image 0.25` + `lru 0.18` |
| 平台支持 | Windows x64（Win32 DWM、原生打印、单实例协作）与 macOS（AppKit / `objc2`）双风格 |
| 代码规模 | `src/` 约 70+ 个模块文件，结构高度模块化，内置 416+ 项单元测试与 UI 回归测试 |

### 本机开发环境核查（事实记录）

| 依赖项 | 本机状态 | 备注 |
|---|---|---|
| Git / Node / Python | 已安装（`git 2.54` / `node v24.15` / `Python 3.14.4`） | 可正常 `git clone` |
| 包管理器 | 已安装 `winget`、`choco` | 未安装 `scoop` |
| Rust 工具链（`rustup` / `cargo` / `rustc`） | **未安装** | 进入代码实施前需安装 `rustup` 并切至 `1.97.1`（或兼容稳定版） |
| Visual Studio C++ Build Tools（MSVC `cl.exe`） | **未安装** | Windows 编译 Rust `x86_64-pc-windows-msvc` 必需链接器 |
| PowerShell 7（`pwsh`） | **未安装**（仅 Windows PowerShell 5.1） | 构建/下载脚本可用 5.1 适配或安装 `pwsh` |
| PDFium 运行库（`pdfium.dll`） | 未下载 | 实施前需拉取 `chromium/7881` 对应 `pdfium-win-x64.tgz` 至 `vendor/pdfium/` |

---

## 2. 核心架构与模块映射

```mermaid
flowchart LR
    UI["src/ui/\n顶栏 Chrome / 多标签 Tabs\n侧栏 Sidebar / 编排 Organizer\n阅读视口 Viewer / 裁剪 Crop / 弹窗 Dialog"]
    ANN["src/annotation/\n工具表 tool.rs / 数据模型 model.rs\n状态机 state/ / 共享路径 paths.rs\n屏幕渲染 render.rs / 离屏 rasterize.rs\n双轨同步 pdf_sync.rs"]
    APP["src/app/\n全局状态 App & TabSession\n消息分发 update/{input,document_ops,view_nav,preferences}\n统一撤销时间线 & 多标签调度"]
    ENG["src/engine/\n单线程 PDFium Worker\n无损源基线重建 document.rs\n文本与坐标映射 extract.rs / text.rs\n导出与打印 jobs.rs / raster.rs / print.rs"]

    UI <--> APP
    ANN <--> APP
    UI --> ANN
    APP <--> ENG
    ENG --> ANN
```

### 2.1 三大核心基石（二次开发的巨大红利）

1. **双轨无损标注持久化（`src/annotation/pdf_sync.rs`）**
   - **轨道一（跨阅读器 100% 视觉保真）**：保存时将每页标注用 `tiny-skia` 以 216 DPI 渲染为紧致包围盒透明位图（含 2 环透明边缘 RGB 膨胀消除 `/SMask` 暗边），写入单个标准 ISO 32000-1 `Stamp` 注释（`/T = "Folio Flow"`、`ReadOnly + Locked`、`/Contents` 置空避免 Chrome 悬停弹窗）。Chrome、Edge、Acrobat、微信及打印均可 100% 还原所有自定义矢量图形，且不遮挡底层 PDF 文字选中。
   - **轨道二（无损二次编辑）**：将全部 `Vec<Annotation>` 序列化为 JSON，存入 PDF 文档级附件 `folio-flow-annotations-index.v1.json`。重新打开时 $O(1)$ 读取附件并在内存中剥离静态 `Stamp`，避免双渲染，一切标注继续支持矢量编辑。
   - **共享路径发射器（`src/annotation/paths.rs`）**：通过 `PathSink` trait 让同一套几何代码同时驱动 Iced GPU Canvas（实时编辑）和 `tiny-skia`（导出 PNG/JPG、打印、保存 PDF），确保**零视觉漂移**。

2. **双类型隔离坐标体系（`src/annotation/geometry.rs` & `src/engine/worker/extract.rs`）**
   - `NormPoint`：存储于未旋转、未裁剪基准页 `[0, 1] × [0, 1]` 空间；
   - `VisPoint`：等比视觉纸面空间 `[0, aspect] × [0, 1]`（保证任意页长宽比下 Shift 正方形/圆/45° 线与旋转几何精确）；
   - `PageView` → `PaperFrame`：集中管理缩放、90°/180°/270° 旋转和 `NormalizedCrop`，使标注在旋转/裁剪后仍保持精确对齐；
   - `ViewMap`：在 Worker 内用 3 点探针自动反解 PDF 用户空间（左下原点、任意初始 `/Rotate` 与非零 `/CropBox` 偏移）与显示空间（左上原点）的精确仿射矩阵及逆矩阵 `inverse_rect`。

3. **源基线无损页面编辑管线（`src/engine/worker/document.rs` & `src/ui/order.rs`）**
   - `EditState` 维护稳定 `source` 页身份的顺序 `PageOrder`、旋转表 `rotations`、裁剪表 `crops`；
   - 每次页面编辑均从 `source_baseline`（原始文件或插页后的内存基线）无损重建，天然支持完整 Undo/Redo；未发生重排/删页时原地修改页面字典，保留书签与文档元数据。

---

## 3. 现有功能与用户需求的逐项差距分析

| 序号 | 用户需求领域 | Folio-Flow 0.5.0 现状 | 核心差距与痛点根因 |
|---|---|---|---|
| 1 | 选中文字右键菜单（高亮/下划线/波浪线/删除线/复制/批注等） | 具备完善的字形级选区、精确行矩形 `PageText::rects` 和跨页复制；文本高亮只能在进入标注模式后切荧光笔工具拖刷 | **全项目无任何右键菜单**（`viewer/widget.rs` 未处理 `Button::Right`）；`Shape` 仅有 `Highlight`（色块），缺少 `Underline` / `Squiggly` / `Strikeout` |
| 2 | 页面加宽（手动加宽 + Word 批注式自动加宽与一体化引线文本框） | 仅有向内裁切 `CropSession` + `NormalizedCrop`（硬钳制在 `0..=1`，仅设 `CropBox` 不改 `MediaBox`）；批注仅有独立 `Text` 和对话 `Bubble` | 不支持向外扩展 `MediaBox + CropBox`；没有「文本高亮 ↔ 引线 ↔ 右侧留白文本框」一体化关联对象及自动防重叠排布 |
| 3 | 箭头首尾样式 + 直线/箭头增锚点拖成平滑曲线 | `Shape::Line` / `Shape::Arrow` 仅有 `start`/`end` 两点；箭头硬编码为单端实心三角 | 无首尾端点样式枚举（燕尾、圆点、开放箭头、菱形等）；无中间控制点/锚点与样条曲线渲染 |
| 4 | 线段多边形工具 + 曲线工具（磁吸闭合 + 闭合填充） | 仅有 `Freehand`（连续采样手绘）和两点 `Line` | 缺少多点击式折线/多边形与平滑曲线工具、缺少靠近起点的磁吸吸附与高亮反馈、缺少闭合填充开关 |
| 5 | 矩形框顶部增加“波浪框” + 画完默认选中 | 矩形支持圆角、描边、填充；但所有新建提交路径（`state/pointer.rs:974, 1065`、`state.rs:836`）均显式设 `self.selected = None` | 缺少波浪矩形边框样式与属性卡顶部切换；画完后自动清空选中，无法立即微调参数预览效果 |
| 6 | 矩形/圆/线/箭头线型（多种虚线）及虚线疏密调节 | Iced 0.14 `canvas::Stroke` 原生含 `LineDash`，`tiny_skia::Stroke` 原生含 `StrokeDash`，但项目尚未接入 | `AnnotationStyle` 与属性面板缺少线型枚举与虚线疏密滑块 |
| 7 | 添加元素增加图层概念（上移/下移等） | 底层 `Vec<Annotation>` 天然决定绘制前后顺序，命中测试已按逆序（顶层优先）查找 | 缺少图层重排命令（上移/下移/置顶/置底）、历史 `Reorder` 命令及右键/属性栏入口 |
| 8 | 标注模式右侧工具栏单击弹出、再单击缩回 | `RailToolClicked`（`state.rs:866-894`）要求 **450ms 内双击**才翻转 `properties_collapsed` | 不符合直觉的单击切换要求；此外原版存在弹簧同步漏调 Bug（见第 4 节） |
| 9 | 左侧页面界面：多选、右键删除/导出、导出弹窗内二次选页、点击页间空白处插页 | 仅 `Organizer` 支持多选；`Sidebar` 仅支持单页点击与拖拽排序，底部按钮固定在当前页后插空白页；`dialog.rs` 导出已支持 PDF/JPG/PNG/MD 与 `Selected` 范围，但为只读摘要 | `Sidebar` 无多选、无右键菜单、无页间间隙点击插入热区；导出弹窗内无法重新勾选或输入页码范围 |
| 10 | 多 PDF 顶栏标签拉长至侧栏按钮左侧 + 默认显示 5 个 + 悬停向下箭头缓动下拉（<0.4s）+ 设置保留原样式 | Windows 左胶囊宽受 `max_left = avail * 0.52` 封顶且与中胶囊间夹 `drag_space`；槽宽触底 `88px` 后左右 padding + 渐隐遮罩吃掉 60px，仅可见 2~3 字；**悬停关闭按钮 `×` 叠在左侧文字首字上方（占 26% 宽度）极易误点关闭** | 需新增默认 `DropdownLimit` 模式拉长左胶囊、限显 5 个 + 末尾向下箭头悬停缓动下拉、右置关闭按钮防误触，并在设置中保留原模式可切换 |
| 11 | 手形工具（不选中文字，仅滑动/移动页面） | 已具备完整鼠标中键平移管线（`Drag::Pan` + `Interaction::Panned` + 原生 `CustomCursor::Grabbing`），但无左键手形工具（且 README 提到的标注模式 Space 平移在源码中实为重定位图形） | 缺少独立手形工具状态、工具栏入口与左键抓手平移分流 |

---

## 4. 调研中发现的原版代码潜在缺陷（顺手修复项）

在精读源码时核实了 4 处原版遗留隐患，后续实施将一并修复：

1. **属性弹窗弹簧漏同步（`src/app/update/input.rs`）**：在 `Select` 工具下点击选中页面标注、按 `Esc` 取消选中、按 `Delete` 删除或执行 `Undo/Redo` 时，未调用 `self.motion.set_annotation_popover(...)`，导致卡片逻辑状态变为显示但弹簧停在 `0.0` 未滑出。
2. **裁剪编辑缓存失效遗漏（`src/app/events.rs:537-546`）**：`complete_edit` 构造 `invalidated` 仅比对 `rotation` 变更而未比对 `crop` 变更，依赖新旧宽高差刷新瓦片；支持页面加宽/等宽框平移时必须显式将页面盒变化纳入 `invalidated`。
3. **插空白页取尺寸索引混用（`src/app/update/document_ops.rs:124`）**：`doc.pages` 按物理 `slot` 索引，而代码传入了 `order.source_at(active_page)`，重排/删页后可能取错参考页尺寸。
4. **PDF 原生 `MediaBox > CropBox` 扩展泄露出血对象风险**：原地扩大 `MediaBox + CropBox` 实现页面加宽时，若原 PDF 在原 `CropBox` 外侧藏有裁切线或残留图形，扩大 `CropBox` 会暴露它们；需在扩展出的空白区叠加纯白背景遮罩。
