# FFPDF（基于 Folio-Flow 的 PDF 阅读器与编辑工具箱）技术与产品设计方案

- **方案定位**：在 Folio-Flow `v0.5.0`（Rust + Iced 0.14 + PDFium）高性能原生底座上，补齐高频 PDF 阅读批注、矢量图形编辑、页面加宽与侧边论文批注、左侧页面管理与精细导出、多标签栏体验优化与手形浏览能力。
- **设计原则**：
  1. **第一性原理**：尽量复用 Folio-Flow 既有的 `PathSink` 双端渲染、`PageView`/`PaperFrame` 坐标体系、双轨 PDF 持久化与源基线无损编辑管线，用最本质的模型统一解决复杂交互；
  2. **KISS 原则**：拒绝过度抽象与脆弱的防御性补丁，新增数据结构全部带 `#[serde(default)]` 保证向前/向后兼容；
  3. **性能与手感不退化**：保持按需动画帧订阅（静止 0 Hz 重绘）、瓦片缓存零闪烁、所有操作纳入统一撤销/重做时间线。

---

## 1. 总体架构与模块改动全景

```mermaid
flowchart TB
    subgraph TopChrome["顶栏与多标签重构"]
        TB1["windows.rs / tabs.rs\n默认扩展至侧栏按钮左侧(最多5个)"]
        TB2["悬停向下箭头 + <0.4s ease_out_cubic 下拉列表"]
        TB3["preferences.rs / dialog.rs\n设置页可切回经典紧凑模式"]
    end

    subgraph ReaderCanvas["阅读视口与核心交互"]
        RV1["viewer/widget.rs\n手形工具(左键抓手) + 右键菜单事件"]
        RV2["文本选中右键菜单\n复制 / 高亮(5色+清除) / 下划线 / 波浪线 / 删除线 / 增加批注"]
        RV3["页面加宽引擎(PageBox)\n原地扩 MediaBox+CropBox + 白底防出血遮罩"]
        RV4["Word 风格一体批注(MarginNote)\n自动右侧加宽 + 高亮 + 联动引线 + 右侧防重叠文本框"]
    end

    subgraph VectorAnnot["矢量标注增强"]
        VA1["tool.rs / ui.rs / state.rs\n单击弹出/再单击缩回 + 画完默认选中"]
        VA2["线型(实/虚/长虚/点/点划) + 虚线疏密调节"]
        VA3["矩形顶栏波浪框 + 箭头首尾样式(燕尾/圆点等)"]
        VA4["直线/箭头中点加锚点 -> Catmull-Rom 平滑曲线"]
        VA5["多边形/曲线工具(12px磁吸闭合+填充) + 图层Z-Order"]
    end

    subgraph SidebarExport["左侧页缩略图与导出增强"]
        SE1["sidebar.rs 多选(Ctrl/Shift) + 右键菜单(删/导/旋/加宽)"]
        SE2["页间空白处悬停显示 + 线，单击直接插页"]
        SE3["dialog.rs 导出弹窗内二次选页(范围输入 + 页码勾选格)"]
    end

    TopChrome --> ReaderCanvas
    SidebarExport --> ReaderCanvas
    VectorAnnot --> ReaderCanvas
```

---

## 2. 核心功能详细设计

### 2.1 选中文本右键菜单与文本标记（对应截图 1，已确认范围）

#### 交互设计
- **触发条件**：无论是否开启标注模式，只要在 Reader 中拖选（或双击/三击选中）了 PDF 文字并点击鼠标右键，立即在指针处弹出轻量毛玻璃上下文菜单（带 `tactile::pop_in` 入场动画，点击外部或按 `Esc` 关闭）。
- **菜单结构（已按用户要求定稿）**：
  1. **复制（Copy）** —— 复用现有 `Engine::copy` 写入剪贴板；
  2. **增加批注（Note）** —— 触发 **2.2 节 Word 式自动加宽侧边批注**；
  3. **高亮（Highlight）** —— 同行横向排布 **5 个快捷预设颜色圆点**（黄、蓝、粉、绿、浅红）+ 最右侧 **「清除高亮」按钮**（红斜线圆圈，与截图 1 一致；点击删除与当前选区重叠的文本标记，支持 Undo）；
  4. **下划线（Underline）** / **波浪下划线（Squiggly）** / **删除线（Strikeout）**；
  5. **添加到书签大纲（Add Outline Item）** —— 将当前选中文本（自动清理多余换行、截断过长文本）设为标题，绑定到当前页与精确纵坐标，一键加入左侧「书签」面板；
  6. **网页搜索（Search with Web）** —— 复用 `src/web.rs` 使用系统默认浏览器搜索选中词（前 80 字符预览）。
  - *明确不做项（已确认）*：`Edit Text`（PDF 原生正文重排）、`Translate PDF`（外链翻译）。

#### 「添加到书签大纲」的技术与持久化设计
- **底层事实**：`pdfium-render 0.9.4` 及上游 PDFium C API 对书签大纲（`/Outlines`）为**只读**，不提供写入 API。
- **双保险持久化方案（兼顾跨阅读器兼容与保存安全）**：
  1. **运行时与左侧「书签」面板**：在 `TabSession` 维护可编辑大纲列表（初始源自 `DocInfo.outline`，支持右键选中文字添加新条目、在书签栏中重命名/调整缩进层级/删除，并纳入统一撤销与脏状态检测），条目同时记录稳定 `source` 页身份与可选页内纵坐标 `top_pt`（点击书签可精准滚动到该段落位置！）；
  2. **保存时写入标准 PDF `/Outlines` 树**：引入轻量纯 Rust `lopdf` 依赖（零 C 工具链依赖），在 `save_current` / `extract` 生成 PDFium 字节流之后，若文档存在新增或修改的书签大纲，使用 `lopdf` 将完整大纲树按 ISO 32000-1 规范写入 Catalog `/Outlines`（UTF-16BE 编码支持中文标题与精确页索引目标）；
  3. **安全兜底**：同步将自定义大纲备份进 `folio-flow-annotations-index.v1.json` 附件。若遇到少数畸形 PDF 导致 `lopdf` 无法解析回写，自动降级保留 PDFium 正常保存 + 附件书签，绝不阻断保存流程。
  - *额外红利*：此机制同时顺带修复原版 Folio-Flow 在重排/删页重建后丢失原 PDF 目录大纲的长期限制（`TD-9`）。

#### 数据模型与渲染落点
- 扩展 `src/annotation/model.rs` 中的 `Shape::Highlight`（不破坏旧 JSON）：
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
  pub enum TextMarkupKind {
      #[default]
      Highlight, // 半透明圆角荧光底色
      Underline, // 底部实线
      Squiggly,  // 底部周期性波浪线（复用 paths::emit_wavy_segment）
      Strikeout, // 居中删除线
  }

  // Shape::Highlight 变体增加带默认值的 kind 字段：
  Highlight {
      quads: Vec<(NormPoint, NormPoint)>,
      #[serde(default)]
      kind: TextMarkupKind,
  }
  ```
- `Viewer`（`src/ui/viewer/widget.rs`）新增 `Interaction::ContextMenu { at: Point, window_at: Point }`。
- 创建文本标记后，自动清除临时文本选区、写入 `AnnotationState` 与统一撤销栈；用户点击该标记可直接改色、切换类型或删除。

---

### 2.2 页面加宽（手动加宽 + Word 风格自动加宽批注）

#### 核心底层原理：无漂移页面扩展盒（`PageBox`）
这是整个方案最本质的架构选择：
- **几何统一**：将 `src/engine/mod.rs` 中的 `NormalizedCrop` 泛化（或并行扩展为允许超界的 `NormalizedCrop` / `PageBox`：`x0 ∈ [-1.5, 1.0]`、`x1 ∈ [0.0, 2.5]`、`y0 ∈ [-1.5, 1.0]`、`y1 ∈ [0.0, 2.5]`）。
  - 原 PDF 正文始终锚定在原纸空间 `[0, 1] × [0, 1]`；
  - 向右加宽 42% 即 `x0 = 0.0, x1 = 1.42`；右侧空白批注区坐标天然为 `x ∈ (1.0, 1.42]`。
  - **巨大收益**：已有 `PageView::paper_frame()` 的数学公式天然支持超界比例，**页面加宽或反复修改加宽幅度时，原正文上所有高亮、图形、批注坐标零偏移、无需重算、可无限次无损撤销！**
  - 需同步调整 `Annotation::clamped_visible_on_page`（按当前 `PageView.crop` 的可视边界钳制，而不是写死 `[0, aspect] × [0, 1]`）与 `complete_edit` 的 `invalidated` 列表（纳入 `crop` 变更检测）。
- **PDFium Worker 持久化（`src/engine/worker/document.rs`）**：
  - 在 `apply_crop` 中：先用 `ViewMap::new(page).inverse_rect(...)` 将扩展后的视觉框映射回 PDF 用户空间 `pdf_rect`（自动适配 0/90/180/270° 页面旋转！）；
  - 当 `pdf_rect` 超出原 `MediaBox` 时：同步调用 `page.boundaries_mut().set_media(union(old_media, pdf_rect))` + `set_crop(pdf_rect)`；
  - **防出血遮罩**：检测若原 `MediaBox` 在扩展方向上大于原 `CropBox`，则在扩展出的新区域绘制一块不透明纯白矩形路径遮罩，防止藏在页外的印刷标记/溢出文字露进批注区。
- **保存重开后的连续批注识别**：
  - 在 `folio-flow-annotations-index.v1.json` 附件中追加 `page_margin_splits: HashMap<u32, f32>`（记录每页正文与右侧加宽区的归一化分界线 `content_right_x`，例如 `1.0 / 1.42 ≈ 0.704`）。保存重开后再次“增加批注”时，若检测该页已有右侧批注栏（`content_right_x < 0.95`），**直接复用现有批注栏而不会二次拉宽页面**！

#### 模式一：手动页面加宽（作用范围、方向与宽度全维度设计）
- **入口**：顶部编辑区（裁切按钮旁增加「页面加宽」按钮）+ 左侧页面缩略图右键菜单「页面加宽…」。
- **1. 作用范围（全面覆盖单页 / 多选 / 指定范围 / 全文档）**：
  底部浮动玻璃胶囊（沿用 `CropOverlay` 视觉体系）提供 4 档清晰切换：
  1. **当前页**（默认，所见即所得，适合给单页留白画图或重点笔记）；
  2. **已选页面**（当在左侧缩略图或编排器多选了多页时自动出现并默认选中，如 `已选 3 页`）；
  3. **指定页码**（展开紧凑页码范围输入框，支持 `3-8`、`1, 4-6, 12` 等常见写法，实时校验总页数边界并统计生效页数）；
  4. **全部页面**（整份文档统一加宽，翻页视觉宽度完全恒定，最适合整篇英文论文精读做康奈尔式侧边笔记）。
- **2. 加宽方向（默认右侧，按需支持四边）**：
  - 默认启用最高频的**「向右加宽」**（左文右注）；
  - 画布上直接提供页面边缘拖拽手柄（重点高亮右侧手柄，同时支持拖动左/上/下边缘扩展），**直接拖动即实时看到白纸被拉宽的效果与实时增量读数**；
  - 底部胶囊内支持切换方向（右侧 / 左侧 / 底部 / 四周），满足偶尔需要左侧装订留白或底部推导公式留白的场景。
- **3. 加宽宽度设计与度量单位**：
  - **主控方式**：**相对百分比（`%`）+ 实时物理换算显示（`pt` / `mm`）**。
    - 原因：百分比能自然适应混合纸张尺寸的 PDF，同时附带 `mm` / `pt` 读数让用户在打印或排版时心里有数。
  - **推荐快捷档位**：`+25%`（紧凑备注栏）/ **`+40%`（标准批注栏，推荐默认）** / `+60%`（宽笔记区）/ `+100%`（双倍对开笔记）+ 连续微调滑块/数值输入（范围 `0% ~ 150%`）。
  - **可逆与防误裁保护**：支持一键「还原原宽」与完整 `Ctrl+Z` 撤销；若该页右侧留白区中已存在批注或图形，点击还原原宽前温和提示用户确认（避免批注被裁出可视区）。
  - **视觉辅助线**：在原正文右缘（`x = 1.0` 或保存重开后的 `content_right_x`）绘制一条极淡的 `1px` 虚线参考线（默认仅屏幕显示、不印入导出/打印），清晰区分正文与空白笔记区。

#### 模式二：Word 风格自动加宽批注（`Shape::MarginNote`）
- **交互流程**：
  1. 在英文论文中选中一段文字 → 右键菜单点击「增加批注（Note）」；
  2. **自动加宽策略与智能宽度公式**：
     - **默认作用范围**：**按需仅加宽当前页**（谁有批注谁加宽，不破坏未批注页面的阅读占比；同时可在「设置」中切换「首次批注时自动加宽全部页面」，或随时通过手动加宽一键将当前页宽同步应用到全部页面）；
     - **智能默认加宽宽度**：采用 **“40% 比例 + 物理宽度上下限钳制”**：
       $$\Delta W_{\text{auto}} = \operatorname{clamp}(0.40 \times W_{\text{page}},\; 180\text{ pt},\; 280\text{ pt})$$
       - 标准 A4（`595 pt ≈ 210 mm`）→ 自动加宽 **`238 pt`（≈ 84 mm，40%）**，每行舒适容纳 12~16 个汉字，手感对标 Word 批注栏；
       - US Letter（`612 pt`）→ 自动加宽 **`245 pt`（40%）**；
       - 窄版文档（如 `360 pt`）→ 保底 **`180 pt`**，防止批注框太窄写不下字；
       - 横版宽页/PPT（如 `960 pt`）→ 封顶 **`280 pt`**，防止右侧留白过于夸张；
     - **复用检测**：若当前页已手动加宽或此前已自动加宽（右侧留白 `>= 160 pt`），**直接复用现有右侧留白栏，不再重复拉宽**。
  3. **视口防跳动体验**：
     - 仅加宽单页时，**不强行缩小整篇文档的阅读字号**；若当前缩放下加宽后的页宽超过视口宽度，自动平滑横向滚动 `scroll_x` 使高亮区与右侧新建文本框同时落在视野内；
     - 当手动执行「全部页面加宽」时，则自动触发一次平滑 `Fit::Width` 让加宽后的整篇文档完美铺满窗口。
  4. 自动创建一体化 `Shape::MarginNote` 对象：
     ```rust
     MarginNote {
         /// 正文选中文本的高亮区域（与普通高亮视觉一致）
         quads: Vec<(NormPoint, NormPoint)>,
         /// 右侧批注栏内文本框的左上与右下角
         box_a: NormPoint,
         box_b: NormPoint,
         /// 批注文字内容
         content: String,
     }
     ```
  4. **自动对齐与防重叠排布**：新批注框左边界对齐右侧留白区（留 12pt 边距），顶部优先对齐 `quads` 首行 `y0`；若与该页已有 `MarginNote` 垂直重叠，自动向下顺延留出 8pt 间距（若触底则向上寻找空位）；
  5. 立即聚焦右侧文本框内的原生多行 IME 编辑器（复用 `text_editor_overlay`），用户直接敲字即可，`Ctrl+Enter` 或点击外部完成提交！
- **一体化联动细节**：
  - **自动引线（Leader Line）**：从高亮文本最右端中点引出，以柔和折线（水平引出至分界线附近 → 斜/圆角折线 → 水平接入右侧文本框左侧中点）与文本框连成一体；
  - **视觉对应**：高亮色、引线色、文本框左侧 3px 主题色竖条使用同一种主题色；选中或悬停任一侧（高亮区或文本框）时，整组（高亮 + 引线 + 文本框）同步加粗/提亮反馈；
  - **拖拽与缩放实时绑定**：在右侧栏拖动批注框上下调整位置、或拉伸调整文本框大小时，**引线实时重算并牢牢连接在原高亮文本与文本框之间**；删除该对象时高亮、引线、文本框一并删除，撤销一次即可全部恢复。

---

### 2.3 箭头首尾样式与直线/箭头增加锚点变平滑曲线

#### 箭头首尾样式（参考 PPT）
- 在 `AnnotationStyle`（`src/annotation/model.rs`）新增（均带 `#[serde(default)]`）：
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
  pub enum EndpointStyle {
      #[default]
      None,      // 无端点
      Triangle,  // 实心三角箭头
      Stealth,   // 燕尾/隐形箭头（尾部内凹，PPT 经典样式）
      OpenArrow, // 开放 V 形折线箭头
      Circle,    // 实心圆点
      Diamond,   // 实心菱形
      Bar,       // 垂直短杠
  }
  // AnnotationStyle 新增字段：
  #[serde(default)]
  pub start_cap: EndpointStyle,
  #[serde(default)]
  pub end_cap: EndpointStyle,
  ```
- `ToolId::Arrow` 默认：`start_cap = None`、`end_cap = Stealth`（燕尾）或 `Triangle`。
- 属性卡片提供「起点样式」「终点样式」两排图标选择器 + 一键「首尾互换」按钮。
- 端点几何由 `paths::emit_endpoint_cap` 统一生成，箭头朝向严格取曲线端点的一阶切线方向，确保弯曲后箭头完美贴合曲线方向。

#### 直线与箭头增加锚点 → 拖为平滑曲线
- **数据模型**：
  ```rust
  Line {
      start: NormPoint,
      end: NormPoint,
      #[serde(default)]
      control_points: Vec<NormPoint>, // 空 = 纯直线，非空 = 平滑样条曲线
  },
  Arrow {
      start: NormPoint,
      end: NormPoint,
      #[serde(default)]
      control_points: Vec<NormPoint>,
  }
  ```
- **核心算法（Centripetal Catmull-Rom → Cubic Bezier）**：
  - 将有序点列 $P_0, P_1, \dots, P_m$（其中 $P_0 = \text{start}, P_m = \text{end}$，中间为 `control_points`）按向心参数化（$\alpha = 0.5$）转为分段标准三次贝塞尔曲线，通过 `PathSink::cubic_to` 同时输出给 Iced Canvas 和 `tiny-skia`。
  - **优势**：曲线**100% 精准穿过每一个锚点**，拖拽手感极度直觉，且数学上保证无尖角、不自交、起止切线解析可得。
- **锚点交互设计**：
  - 选中任意 `Line` / `Arrow` 后：
    1. 起点、终点及已有中间锚点显示为**实心蓝色圆/方手柄**，拖动即可实时改变曲率；
    2. 相邻节点之间的曲线中点处，自动显示一枚**半透明「+」虚拟中点手柄**——**直接按下拖动这个虚拟中点**即当场插入一个新锚点并拖成平滑曲线！（无需先切换子工具）；
    3. 也支持在选中直线/箭头后，右键点选「在此处添加锚点」或「删除此锚点」，以及 `Alt+单击` 或双击某中间锚点将其移除。
  - 命中测试（`hit_test.rs`）：对每段贝塞尔曲线做 12~16 段自适应折线细分后计算点到折线最短距离，保证弯曲线段的点击选中与直线一样精准。

---

### 2.4 线段多边形工具与曲线工具（磁吸闭合 + 闭合填充）

- **新增工具注册（`src/annotation/tool.rs`）**：在 `ToolGroup::Shape` 中新增：
  - `ToolId::Polygon`（线段多边形，快捷键 `P`）
  - `ToolId::Curve`（平滑曲线，快捷键 `U`）
- **数据模型**：
  ```rust
  Polygon {
      points: Vec<NormPoint>,
      closed: bool,
  },
  Curve {
      points: Vec<NormPoint>,
      closed: bool,
  }
  ```
  - 当 `Curve { closed: true }` 时，使用**周期性闭环 Catmull-Rom 样条**，闭合接缝处 C1 光滑连续。
- **多点连续绘制状态机与磁吸闭合**：
  ```mermaid
  stateDiagram-v2
      [*] --> Idle
      Idle --> Drawing: 左键单击落第1点
      Drawing --> Drawing: 左键单击追加顶点\n(Shift 45°约束 / Backspace 撤销上一点)
      Drawing --> SnappingStart: 点数>=3 且距起点 <= 12px\n显示磁吸光环 + 光标吸附起点
      SnappingStart --> Drawing: 指针移出 12px 磁吸半径
      SnappingStart --> CommittedClosed: 左键单击 -> closed=true 提交并选中
      Drawing --> CommittedOpen: 双击 / Enter / 右键完成 -> closed=false 提交并选中
      Drawing --> Idle: Esc 取消绘制
  ```
  - **磁吸视觉细节**：指针进入起点 `12.0 px` 逻辑像素半径内时，预览线段/曲线末端强吸附至精确起点坐标，并在起点绘制一个明显放大的双环磁吸靶标（外环半透明高亮扩散圈 + 实心高亮圆心），彻底解决手动画点无法精准重合的问题。
- **闭合填充与后期编辑**：
  - `closed == true` 时支持填充开关与填充色（未闭合折线/曲线自动隐藏或禁用填充开关）；
  - 提交后默认处于选中态：支持整体拖动、8 手柄缩放/旋转、以及拖动任意顶点与中点加锚点编辑。

---

### 2.5 矩形波浪框、线型与虚线疏密、画完默认选中与单击折叠

1. **矩形框设置卡顶部增加「波浪框」**
   - 在 `AnnotationStyle` 新增 `#[serde(default)] pub rect_border: RectBorderStyle`（`Normal | Wavy`）。
   - 在 `property_popover`（`src/annotation/ui.rs`）中，当当前工具或选中对象为 `Rect` 时，**在设置卡最顶部**（标题栏正下方）放置滑动二选一分段：`[ 矩形框 | 波浪框 ]`。
   - `paths::emit_wavy_rect`：沿矩形四边按周长自适应划分为整数个光滑圆弧/贝塞尔波峰波谷，四角平滑闭合，**同时支持描边、虚线与内部填充**。当处于 `Wavy` 模式时，圆角滑块可自动隐藏或转为「波浪幅度/波长」微调。

2. **统一线型与虚线疏密调节**
   - 在 `AnnotationStyle` 新增：
     ```rust
     #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
     pub enum StrokePattern {
         #[default]
         Solid,    // 实线
         Dashed,   // 标准虚线
         LongDash, // 长虚线
         Dotted,   // 点线
         DashDot,  // 点划线
     }
     // AnnotationStyle 新增：
     #[serde(default)]
     pub stroke_pattern: StrokePattern,
     /// 虚线疏密/间距缩放系数（0.4 = 紧凑，1.0 = 默认，2.5 = 稀疏）
     #[serde(default = "default_dash_scale")]
     pub dash_scale: f32,
     ```
   - 在 `Rect`、`Ellipse`、`Line`、`Arrow`、`Polygon`、`Curve` 的属性卡片中展示「线型」图标行；当选择非实线时，下方平滑展开「虚线间距（疏密）」滑块（600ms 撤销合并 `CoalesceKind::DashScale`）。
   - **渲染一致性兜底**：调研确认 Iced 0.14 `canvas::Stroke` 和 `tiny_skia::Stroke` 均原生支持虚线数组；实施时先用单元像素对比测试验证 `wgpu`（lyon）与 `tiny-skia` 在圆角矩形、贝塞尔曲线、波浪框上的虚线一致性；若 `wgpu` 在曲线虚线上存在相位偏移或不支持情况，则在 `paths.rs` 用统一弧长采样虚线分割器 `emit_dashed_path` 输出给双端，确保 100% 像素一致。

3. **画完默认选中（全元素统一，已确认）**
   - 修改 `src/annotation/state/pointer.rs` 与 `state.rs` 的全部新建提交路径：画完 `Rect`（含波浪框）、`Ellipse`、`Line`、`Arrow`、`Polygon`、`Curve`、**`Freehand`（自由画笔）、`Highlight`（荧光笔/文本标记）**以及 `MarginNote` 提交后，**统一设 `self.selected = Some((source, id))`**，同时保持当前绘图工具激活不变。
   - **兼顾改参与连续绘制**：
     - 刚画完（哪怕是刚写完一笔自由画笔或刷完一条荧光笔）立刻呈现选框，此时调右侧颜色/粗细/不透明度/虚线/波浪/箭头/填充/图层，**立即实时生效于刚画好的元素**；
     - 若无需改参数，在空白画布继续按下拖拽即可直接无缝画下一笔/下一个图形，不打断连续书写节奏！
   - 同步修复调研发现的原版 `set_annotation_popover` 漏调问题：封装统一的 `sync_annotation_popover_motion()` 在选中态变化时始终驱动属性卡片弹簧。

4. **右侧工具栏单击弹出、再单击缩回**
   - 改造 `src/annotation/state.rs` 的 `AnnotationMessage::RailToolClicked(tool)`：
     - 点击**非当前激活**的带属性工具 → 切换工具并强制展开 `self.properties_collapsed = false`；
     - **再次单击当前已激活**的带属性工具 → 直接翻转 `self.properties_collapsed = !self.properties_collapsed`（移除旧的 450ms 双击检测逻辑与 `last_tool_click`）；
     - 复用现有 `motion.annotation_popover` 弹簧与 `surface::slide_clipped` 裁切套筒动画，实现丝滑弹出/缩回。

---

### 2.6 标注元素图层概念（Z-Order）

- **底层真相源**：直接利用 `annotations[source]: Vec<Annotation>` 的顺序（索引 `0` 为最底层，末尾为最顶层），无需冗余 `z_index` 字段。
- **新增命令与撤销支持（`src/annotation/history.rs`）**：
  - `AnnotationMessage::ReorderSelected(LayerOp)`，其中 `LayerOp::{BringForward, SendBackward, BringToFront, SendToBack}`；
  - `AnnotationCommand::Reorder { source, id, from_index, to_index }`，完全融入统一 Undo/Redo 与脏标记检测。
- **操作入口**：
  1. **标注右键菜单**：在页面右键点击任意标注对象（若未选中则先自动选中），弹出上下文菜单：上移一层、下移一层、置于顶层、置于底层、复制、删除；
  2. **属性面板底部图层条**：当有元素被选中时，显示紧凑 4 键图层按钮（置底 / 下移 / 上移 / 置顶）与当前层级指示（如 `图层 3 / 5`）；
  3. **快捷键**：`Ctrl+]`（上移一层）、`Ctrl+[`（下移一层）、`Ctrl+Shift+]`（置于顶层）、`Ctrl+Shift+[`（置于底层）。

---

### 2.7 左侧页面界面增强（多选 + 右键删除/导出 + 导出内二次选页 + 点空白插页）

1. **左侧缩略图多选（`src/ui/sidebar.rs`）**
   - 在 `sidebar::State` 新增 `selected: HashSet<u32>`（存稳定 `source` ID）与 `anchor: Option<u32>`，复用与 `organizer::State` 完全一致的单选 / `Ctrl+Click` 加反选 / `Shift+Click` 连续多选规则；
   - 视觉区分：**当前阅读页**保留淡描边指示，**侧栏选中页**显示强调色边框与角标复选态；
   - `App::target_slots()` 优先返回侧栏多选集合（多于 1 页或由侧栏触发操作时）。

2. **左侧缩略图右键菜单**
   - 在 `sidebar::Canvas::update` 监听 `mouse::Button::Right`：若右键命中已选中页之一则保留全部多选，否则单选命中页；
   - 弹出上下文菜单（挂主视口顶层浮层）：
     - **导出所选页面…（共 N 页）** → 打开导出弹窗并默认选中 `ExportScope::Selected`、预填所选页码；
     - **提取为单个 PDF…** → 可直接走导出弹窗（预切至 PDF 格式 + 已选页），也可保留快捷入口；
     - **在此页前插入空白页 / 在此页后插入空白页 / 插入 PDF 或图片…**；
     - **向左旋转 / 向右旋转 / 页面加宽…**；
     - **删除所选页面（共 N 页）**（剩余至少 1 页时启用）。

3. **导出弹窗内二次选页（`src/ui/dialog.rs` & `src/app/file_dialog.rs`）**
   - 导出格式维持已有的 `PDF（合并单个 PDF）/ JPG（图片）/ PNG（图片）/ Markdown` 四选一；
   - 当导出范围选择「选定 / 自定义页面」时，展开**双向同步二次选页区**：
     - **页码范围输入框**：自动填入从侧栏带入的压缩区间字符串（如 `1-3, 5, 8`），支持自由增删修改并实时校验合法性（超出总页数时温和提示）；
     - **快捷页码网格**：紧凑可滚动页码胶囊矩阵（`1` `2` `3` …），单击单个页码即时切换勾选/排除状态，附带「全选 / 反选 / 仅奇数页 / 仅偶数页」快捷按钮；
     - 确认导出后自动将更新后的 `pages: Vec<u32>` 传给 `extract_with_annotations`（单个 PDF）或 `export_raster_with_annotations`（PNG/JPG 图片），且保留所有标注、旋转、裁剪与页面加宽效果。

4. **单击页面之间空白处插入新页面（已确认弹 2 项浮窗）**
   - 改造 `sidebar::PageLayout`：显式区分「缩略图卡片主体」与「页间空白插入带」（每两张卡片间预留 `12px` 间隙热区，加上首页顶部与末页底部热区）；
   - 鼠标悬停在页间空白带时，平滑浮现一条**主题色细线 + 居中 `+` 圆形小图标**（避免误触，所见即所得）；
   - 单击该插页线时，在指针处弹出轻量 2 选项浮窗（带 `tactile::pop_in` 入场）：
     - **插入空白页**（按相邻参考页尺寸，精准插入到该槽位 `slot`，顺手修复原版取参考页尺寸时的 `slot`/`source` 索引混用 Bug）；
     - **从文件插入（PDF 或图片）**（打开系统文件选择器，支持 PDF 及 PNG/JPG/WebP/BMP/GIF/TIFF，直接复用 `engine.import_pages` 插入到该精确槽位 `slot`）。

---

### 2.8 多 PDF 顶栏标签优化（拉长至侧栏左 + 限显 5 个 + 悬停缓动下拉 + 设置切换）

#### 偏好设置与兼容保留
- 在 `src/preferences.rs` 新增持久化配置 `tab_bar_mode`（文件 `tab-bar-mode.txt` 或并入用户偏好）：
  - `TabBarMode::DropdownLimit`（**新默认**）：拉长至侧栏按钮左侧 + 最多显示 5 个标签 + 悬停向下箭头缓动下拉；
  - `TabBarMode::ClassicInline`（**保留原样式**）：完全保留 Folio-Flow 原本的紧凑内联与横向滚动行为。
- 在「设置」弹窗主页（`src/ui/dialog.rs::view_settings`）增加「多标签显示方式」切换项，用户可随时即时切换。

#### 新默认模式（`DropdownLimit`）布局与动效规格
1. **宽度分配（`src/ui/chrome/windows.rs`）**：
   - 多标签（`tab_count > 1`）时，去掉原 `max_left = avail * 0.52` 限制；
   - 左胶囊直接拉长到中胶囊（第一个按钮即为「侧栏按钮」）左侧仅留固定安全间距 `MIN_GAP = 8.0 px`：
     - `left_width = avail - center_width - right_width - MIN_GAP * 2.0`（窗口拖动区仍完整保留在「中胶囊与右胶囊之间」及胶囊顶部边缘）；
     - 以 `1360 px` 默认窗口为例，左侧标签区净宽可显著增大，放 5 个标签时每个标签都能清晰展示更多汉字/文件名！
   - **彻底解决误点关闭**：
     - 将标签的悬停关闭按钮 `×` 从**左侧**移至**右侧**独立区域（仅在右侧留 22px 独立热区，绝不覆盖文件名开头），并同步缩减过大的 `TAB_HORIZONTAL_PAD`（从左右共 38.4px 降至更紧凑的 10~12px），大幅提升文字有效显示宽度！
2. **最多显示 5 个 + 向下箭头触发器（已确认冒泡与仅显溢出）**：
   - `MAX_VISIBLE_TABS = 5`；
   - 若打开数 `<= 5`：全部展示在左胶囊内，无向下箭头；
   - 若打开数 `> 5`：顶栏直接显示前 5 个标签，末尾紧跟 `28×28 px` 的向下箭头按钮（`Icon::ChevronDown`，可显示紧凑数量角标如 `+N`）；
   - **下拉列表仅显示第 6 个及以后被折叠的 PDF**（不与顶栏前 5 个重复，列表干净直接）；
   - **第 6+ 个切换自动冒泡至第 5 槽位**：当用户单击下拉列表中的某个 PDF（索引 `idx >= 5`）切换主界面时，将其移动至索引 `4`（顶栏第 5 个可见位），原第 5 个顺延退入下拉列表首位，确保当前正在查看的 PDF 永远在顶栏清晰高亮可见。
3. **悬停缓动下拉弹窗（< 0.4s）**：
   - 在 `src/motion.rs` 为 `Tween` 增加可配置曲线（新增 `Easing::EaseOutCubic`：`1 - (1 - t)^3`，起步迅捷、落位柔和）；
   - 触发机制：
     - 鼠标移入（`on_enter`）向下箭头区域 → 取消收起计时器，启动展开缓动 **`260 ms`**（严格 `< 400 ms`，实机测试手感后可在 `220~350 ms` 区间微调）；
     - 鼠标从箭头平滑移入下拉列表区域 → 保持展开；
     - 鼠标同时离开箭头与下拉列表区域 → 启动 **`140 ms` 防抖宽限期**，若未移回则以 **`180 ms`** 缓动平滑收起（彻底避免鼠标经过缝隙时弹窗闪退）；
     - 同时也支持直接单击箭头立即开关（照顾触控板/键盘习惯）。
   - 下拉列表内容：毛玻璃卡片（宽 `260~320 px`，最大高度自适应可纵向滚动），**仅列出第 6 个及以后被折叠的 PDF 文档**，每行显示完整文件名、未保存圆点 `●` 与右侧独立关闭 `×`；**单击某项后主界面立即切换并冒泡至顶栏第 5 槽位，同时平滑收起下拉**。
   - **macOS 风格兼容**：选择 `DropdownLimit` 时，macOS 独立浮动标签栏同样遵循最多显示 5 个 + 末尾向下箭头悬停缓动下拉的逻辑。

---

### 2.9 手形工具（Hand / Pan Tool）

- **状态定义**：在 `TabSession`（或全局阅读工具态）增加 `pub hand_tool: bool`（与标注模式内的 `ToolId::Hand` 保持一致同步）。
- **入口**：
  1. 顶栏中胶囊阅读区增加「抓手/手形工具」切换图标（快捷键：阅读模式 `H` 切换，或全局任意时刻**按住 `Space` 临时切换为手形工具**，松开即恢复原工具，标注绘制拖动中除外）；
  2. 标注模式右侧工具栏顶部 Pointer 组增加 `ToolId::Hand`（位于选择/缩放旁）。
- **底层交互（`src/ui/viewer/widget.rs`）**：
  - 传入 `hand_tool: bool` 到 `Viewer` widget；
  - 手形激活时：
    - 悬停光标强制显示 `mouse::Interaction::Grab`，左键按下立即进入已有的 `Drag::Pan { last: position }` 并切换 `Grabbing` 光标；
    - 左键按下/拖动/释放全链路**拦截并消费事件**，绝不触发文本选中 (`Drag::Select`)、超链接点击或标注命中/绘制；
    - 保留滚轮滚动与 `Ctrl+滚轮` 缩放，以及双击空白等非干扰体验。

---

## 3. 风险点与规避策略

| 风险项 | 影响面 | 规避策略 |
|---|---|---|
| 1. `iced_wgpu 0.14` 曲线虚线可能与 `tiny-skia` 表现不一致 | 线型/虚线疏密效果 | 先写单元测试对比 `wgpu` / `tiny-skia` 虚线表现；若发现差异，直接在 `paths.rs` 用统一弧长采样分割器输出纯实线子段，彻底消除后端差异 |
| 2. 原 PDF `MediaBox > CropBox` 时加宽暴露页外出血内容 | 页面加宽洁净度 | 在 Worker 执行扩展时比对原 `MediaBox` 与原 `CropBox`，对扩展出的右侧新区域叠加纯白矩形遮罩 |
| 3. 多次加宽 + 保存重开后重复加宽导致页面过宽 | Word 式论文批注体验 | 在 PDF 附件 JSON 中持久化每页的 `content_right_x`，重开后识别已有右侧批注栏并直接复用 |
| 4. 大量批注卡片重叠或缩放后编辑器位置偏移 | 论文密集批注场景 | `MarginNote` 创建时做纵坐标冲突检测自动下移避让；编辑器定位严格走 `PageView::paper_norm_to_screen` 与现有 `text_editor_overlay` 管线 |
| 5. 本机目前未安装 Rust + MSVC 工具链 | 无法立即本地编译运行 | 确认方案后第一步先通过 `winget` 安装 Visual Studio C++ Build Tools + `rustup`（`1.97.1`）并拉取 `pdfium.dll`，跑通 `cargo test` 基线后再开始编码 |

---

## 4. 分阶段实施路线图（确认方案后按序执行）

| 阶段 | 核心交付内容 | 验收标准 |
|---|---|---|
| **阶段 0：工程初始化与基线验证** | 安装 Rust + MSVC 工具链；基于 `Folio-Flow` 初始化 FFPDF 项目目录并拉取 `pdfium.dll`；跑通全部既有 416+ 单元测试与 Release 打包 | `cargo test --locked -- --test-threads=1` 全绿，程序可正常启动打开 PDF |
| **阶段 1：阅读交互与基础体验** | ① 手形工具（左键抓手 + `Space` 临时抓手）<br>② 标注右侧工具栏单击弹出/再单击缩回 + 修复原版弹簧同步 Bug<br>③ 全元素画完默认选中（含自由画笔与荧光笔）<br>④ 选中文本右键菜单（复制/5色高亮+清除/下划线/波浪线/删除线/添加到书签大纲 + `lopdf` 持久化/网页搜索） | 实机测试阅读拖移无误选、选中文本右键即时标色/清除/加书签、画完任意元素直接改参实时生效 |
| **阶段 2：矢量图形高级能力** | ① 线型（5种）+ 虚线疏密滑块<br>② 矩形顶部波浪框切换<br>③ 箭头首尾样式（PPT 样式）+ 直线/箭头中点加锚点变平滑曲线<br>④ 线段多边形与曲线工具（12px 磁吸闭合 + 闭合填充）<br>⑤ 图层 Z-Order（右键 + 属性栏 + 快捷键 + Undo） | 所有新图形在实时 Canvas、保存重开、Chrome 打开、导出 PNG/JPG 与打印中像素级一致 |
| **阶段 3：页面加宽与 Word 式批注** | ① `NormalizedCrop` 扩展支持与 Worker `MediaBox + CropBox` 原地加宽 + 防出血白罩<br>② 手动页面加宽交互（边缘拖拽 + 方向 + `25%/40%/60%/100%` 预设/滑块 + 当前页/已选页/指定页码范围/全部页 + 还原/Undo）<br>③ 选中文本右键「增加批注」自动加宽（`clamp(40%, 180pt, 280pt)`）+ `MarginNote` 一体化高亮/引线/右侧防重叠文本框 | 对英文论文选中多段文字连续加批注，自动加宽不重复拉宽、拖拽批注框引线不脱钩、指定页码加宽与还原准确、保存后外部阅读器完整可见 |
| **阶段 4：左侧页面管理与导出升级** | ① 左侧缩略图多选（Ctrl/Shift）与右键菜单（删/导/旋/插/加宽）<br>② 导出弹窗内二次选页（页码范围输入 + 页码网格双向同步，导出图片或单个 PDF）<br>③ 页间空白处悬停 `+` 线，单击弹出「插入空白页 / 从文件插入」浮窗 | 多选导出为图片和单个 PDF 正确；弹窗内增删页码精准生效；页间空白点击准确插页并可撤销 |
| **阶段 5：多标签栏重构与验收打磨** | ① `TabBarMode` 设置项（默认扩展下拉，保留经典紧凑）<br>② 左胶囊拉长至侧栏按钮左侧 + 限显 5 个 + 右置关闭防误触<br>③ 向下箭头悬停缓动下拉（仅显第 6+ 个折叠 PDF，点击切换冒泡至第 5 槽位，260ms `ease_out_cubic` + 140ms 防抖宽限）<br>④ 自动化测试补全 + 全功能实机体验调优 | 打开 8~12 个 PDF 测试标签宽敞清晰、无误点关闭、悬停下拉丝滑顺手（<0.4s）且当前文档始终在顶栏可见 |

---

## 5. 已确认决策记录与页面加宽最终确认项

### 已确认决策（2026-12-05）
1. **目录结构**：源码位于根目录 `d:\Work\AI\Ai-project\FFPDF\`，保留 `docs/` 存放全部调研与方案文档。
2. **选中文字右键菜单**：不做 `Edit Text` 与外链翻译；**做「添加到书签大纲」**（通过 `lopdf` 写入标准 PDF `/Outlines` + 附件兜底双保险）。
3. **画完默认选中**：**全部新增标注元素**（含自由画笔与荧光笔）提交后默认保持选中态（同时不切走当前工具，空白处可直接续画）。
4. **左侧页间空白处单击插页**：悬停浮现 `+` 插入线，单击弹出轻量 2 选项浮窗：**「插入空白页 / 从文件插入（PDF 或图片）」**。
5. **超出 5 个 PDF 的下拉列表**：**仅显示第 6 个及以后被折叠的 PDF**；单击切换至第 6+ 个 PDF 时，自动冒泡至顶栏第 5 槽位（原第 5 个顺延入下拉列表首位）。

### 待最终确认（页面加宽方案）
- 请确认 **第 2.2 节** 关于页面加宽的作用范围、方向、宽度公式与视口防跳动设计是否符合您的预期。确认后即启动阶段 0（安装编译环境与初始化工程）并按路线图分阶段交付。
