# FFPDF 二期优化与 PDF 原生注释方案

> 基于第一期（v1.0，提交 `1c54923`）在 Windows 实机测试中的反馈，整理为 4 个渐进式实施阶段。本方案遵循 KISS 原则与 Windows / macOS 同源跨平台架构。

---

## 阶段一：品牌更名、核心 Bug 修复与基础阅读交互

1. **软件更名为 FFPDF**
   - 更新应用标识、窗口标题、设置页「关于 FFPDF」入口与详情页（明确注明“基于开源项目 Folio Flow 构建”）、默认应用提示文案及 Cargo 二进制/元数据配置（保持 `folio` 兼容或主可执行文件为 `ffpdf.exe`）。
2. **修复正文选中文字右键 & 侧栏页面右键失效**
   - 修正 `src/app/update/mod.rs` 中清空 `self.context_menu` 的白名单：避免 `SidebarPagesFrame`、`SidebarPageContextMenu`、`SidebarGapClicked`、`SidebarScrolled`、`Key(ModifiersChanged)`、`TabHover`、`TabOverflowHover`、`Viewer(Hovered/Released)`、`WindowFocus`、`ScaleFactor` 等高频无害消息将刚弹出的菜单静默清空；
   - 支持在已打开菜单时于别处右键直接在新位置重开，而非仅关闭；
   - 补齐 `iced_test::Simulator` 真实右键事件回归测试。
3. **修复文字下划线与波浪线垂直位置**
   - 下划线与波浪线不再复用荧光笔上下外扩后的矩形底边，改为基于未膨胀字框底边微向上收紧（紧贴选中文字底部），屏幕渲染、光栅化与 PDF 原生输出保持一致。
4. **修复多 PDF 下拉黑块 Bug + 支持长按拖拽到顶栏指定槽位或主界面**
   - 修正 `src/ui/tabs.rs` 中 `+N ▾` 按钮和下拉列表激活项的文本/图标颜色为 `palette.on_accent`；
   - 下拉列表项支持鼠标左键长按拖拽：
     - 拖至顶栏前 5 个标签槽位中的第 `k`（`0..5`）个位置松手，即插入到第 `k` 个位置并激活，原第 5 个标签顺延移入下拉列表；
     - 拖至主界面阅读区松手，立即切换至该 PDF 并冒泡到第 5 槽位可见。
5. **手形工具真实手掌光标**
   - 在 `src/app/native_window.rs` DPI 自适应 SVG 光标管线中新增 `CustomCursor::Grab`（张开五指手掌）并精修 `CustomCursor::Grabbing`（五指微弯抓握/翻页感），Windows 与 macOS 均生效。
6. **修复多段线 Shift 键水平/竖直落点偏差 & 删除工具名称括号说明**
   - `pointer_down_with_select` 接收 `shift: bool`，绘制 `Polygon` / `Curve` 添加后续顶点且按住 `Shift` 时按与预览一致的 `constrain_angle_45` 约束落点；
   - 将工具显示名精简为 `线段多边形` / `曲线`。
7. **加深向右加宽底部菜单底色**
   - 为 `src/ui/expand.rs` 底部操作胶囊提供高不透明度样式，确保叠加在白色 PDF 页面上时文字和按钮清晰锐利。
8. **页面超宽时增加底部横向滚动条**
   - 在 `Viewer` 中对称实现 `horizontal_scrollbar()` 与拖拽/轨道点击逻辑，当内容宽度大于视口宽度时于底部显示圆角横向滚动条。
9. **左侧页面/书签栏快捷收起与展开按钮**
   - 展开态：紧贴「书签」右侧放置 `28×28` 细线矢量向左收起按钮（`Icon::ChevronLeft`）；
   - 收起态：在窗口左边缘中部贴边悬浮极简柔和半透明耳标（`Icon::ChevronRight`），悬停高亮，点击一键展开。

---

## 阶段二：全局字体、高亮预设色、更多颜色与屏幕取色、书签大纲增强

1. **全文本输入字体设置**
   - `AnnotationStyle` 新增 `font_family: Option<String>`（向后兼容）；
   - 借助 `iced` 内置跨平台 `cosmic_text::fontdb` 枚举系统字体（常用中英文字体置顶），在纯文本、气泡、批注文本框属性面板及编辑态均支持字体切换，同步应用于编辑框、Canvas 渲染、光栅化与 PDF 原生输出。
2. **设置中自定义默认高亮预设色**
   - 在偏好配置中持久化 5 个默认高亮色；设置界面提供 5 色圆点编辑与恢复默认；正文右键高亮与荧光笔工具同步读取。
3. **全局「更多颜色」选色面板 + 屏幕取色（Eyedropper）**
   - 所有选色位置增加调色板入口，弹出紧凑 HSV 2D 色板 + 色相条 + HEX 输入框 + 屏幕取色按钮；
   - Windows 端使用 Win32 `GetCursorPos` + `GetDC(NULL)` + `GetPixel`，macOS 端封装 CoreGraphics 1×1 屏幕采样，保持跨平台一致。
4. **书签大纲 3 项增强**
   - **智能位置插入**：添加到书签大纲时，插入到「最后一个页码 ≤ 当前页」的已有书签下方；
   - **双击/右键重命名**：支持双击书签行内 `text_input` 编辑名称与右键菜单「重命名 / 删除」；
   - **拖拽排序**：支持在书签列表内拖拽调整顺序，并随保存写入 PDF `/Outlines`。

---

## 阶段三：批注高级交互与延迟加宽页面规则

1. **正文高亮区域可调**：选中批注时在高亮首尾显示可拖动起止手柄，拖动实时重新计算文字选区并更新 `MarginNote.quads`。
2. **连接线锚点弯曲**：为 `Shape::MarginNote` 增加 `control_points: Vec<NormPoint>`，复用直线/箭头的 Catmull-Rom 锚点增删与拖拽机制。
3. **连接线两端四向附着小圆点**：高亮侧与文本框侧均支持 `AnchorSide { Auto, Left, Right, Top, Bottom }`，选中批注时两端均可通过小圆点在上下左右四边切换吸附。
4. **延迟自动加宽规则**：
   - 首次对无右侧白边页面添加批注时自动加宽一次提供基础批注区；
   - 后续再添加批注不再因右侧已有其他文本框/图形而重复叠宽，默认显示在右侧由用户拖动调整位置；
   - 当用户拖动批注框/文本框超出当前页面边缘时，自动按超出量 + 安全留白扩页并保持原内容视觉位置稳定。

---

## 阶段四：PDF 通用原生标准注释保存与双向回读同步

1. **逐对象 ISO 32000-1 原生 `/Annots` 写入（基于 `lopdf`）**
   - 文本标记 → `/Highlight`、`/Underline`、`/Squiggly`、`/StrikeOut`（带 `/QuadPoints`）；
   - 文本框 / 批注框 → `/FreeText`（UTF-16BE `/Contents`、`/DA`、标准 `/AP` 外观流；批注写 `/IT /FreeTextCallout` + `/CL`）；
   - 几何与路径 → `/Square`、`/Circle`、`/Line`（含 `/LE`）、`/PolyLine`、`/Polygon`、`/Ink`；
   - 高级造型（波浪矩形、燕尾/圆点端点、平滑曲线、气泡）→ 每个对象独立写入 1 个无锁标准注释（独立 `/AP` 外观流），确保其他 PDF 软件至少可以单独选中、移动和删除每一个元素。
2. **无损回读与外部修改对齐**
   - 通过 `/NM` 记录 `ffpdf-ann-<id>`，FFPDF 重开文档时自动对齐第三方软件的删除和 `/FreeText` 文字修改，同时保留 FFPDF 高级矢量属性。

---

## 跨平台说明（Windows / macOS）

本项目采用 Windows / macOS 同源架构：核心引擎、标注模型、UI 布局完全共享；平台相关接口（窗口框架、菜单、SVG 光标、屏幕取色）统一隔离在 `#[cfg(windows)]` / `#[cfg(target_os = "macos")]` 中。Windows 上完成全部开发后，macOS 仅需在 macOS 环境或 CI `macos-latest` 上链接 `libpdfium.dylib` 编译打包即可发布。
