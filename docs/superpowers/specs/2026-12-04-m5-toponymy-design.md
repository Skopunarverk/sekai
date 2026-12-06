# Sekai 人文地理层 M5 设计规格：程序化地名与地图标注

日期：2026-12-04  
状态：M5a 已交付（`3534346`）；M5b 已按 §7 修订实施  
分支：`research/cities-and-roads`  
前置文档：
- [AGENTS.md](../../../AGENTS.md)
- [2026-12-03-human-geography-roadmap.md](./2026-12-03-human-geography-roadmap.md)（M5 定位）
- [2026-12-03-m4-civilization-design.md](./2026-12-03-m4-civilization-design.md)（文化圈、政权、`CivilizationSnapshot`）
- [2026-12-03-m3a-water-transport-design.md](./2026-12-03-m3a-water-transport-design.md)（聚落、港口）

用户裁定（2026-12-04）：
1. **书写形式**：地图标注与检视栏以**汉字音译名**为主，检视栏同时给出**拉丁转写**（例：`卡尔图罗（Kalturo）`）。
2. **交付切分**：M5a（造词引擎 + 文化/政权/聚落地名 + 2D/3D 避让标注）与 M5b（山脉、大河、海域的要素提取与命名标注）分两次提交，本轮都做，各自可在 UI 上独立验收。

---

## 1. 目标、边界与版本策略

### 1.1 范围
- **M5a**：为每个文化圈生成一套确定性的“命名语言”（音系 + 构词），以文化语言为政权、文化（族名）、聚落生成专名；在 2D 地图与 3D 球体上按缩放分级、带避让地排版政权/文化/聚落标注；检视栏与悬停面板显示同一份地名。
- **M5b**：提取主要山脉、大河干流、海域，以就近文化的语言命名并标注（见 §7 提纲）。

### 1.2 显式边界
- **不改上游**：自然管线、M1、M4、M2/M3a 的算法与产物均不变，`HUMAN_HABITAT_MODEL_VERSION`、`HUMAN_CIVILIZATION_MODEL_VERSION`、`HUMAN_SETTLEMENT_ROUTES_MODEL_VERSION` 不升。
- **新阶段、新版本**：新增 `ToponymyStage`（`human.toponymy-current`，`HUMAN_TOPONYMY_MODEL_VERSION = 1`），依赖 `CivilizationArtifact` 与 `SettlementRouteArtifact`，接入 `civ_atlas_world_graph()` 末尾。生成器身份由阶段清单自动变化（`project_file::current_generator_identity`），旧工程按既有流程提示升级；无新增作者输入，`PROJECT_FORMAT_VERSION` 不变。
- **真值与呈现分层**：地名是真值层 T 上实体（`CultureId`、`PolityId`、`SettlementId`）的确定性属性，进入 artifact 与指纹；标注锚点、字号、避让、显隐全部属于呈现层（`src/view/`），是已发布快照与视图状态的纯函数，不进 artifact。
- **不做**：多词名、属格/冠词结构、历史更名、方言渐变、语言谱系、用户手改地名。专名只有一个词。

---

## 2. 命名语言（`src/world/human/toponymy/`）

### 2.1 方法来源
采用 Martin O'Leary 的 naming-language 方法（O'Leary 2015，*Generating fantasy maps*；参考实现 `mewo2/naming-language`，MIT）：每种语言随机抽取辅音集、元音集、韵尾集与音节结构，音节作为语素，语素按语义键复用，从而同一语言的地名共享“词根”，不同语言听感不同。

### 2.2 为汉字音译收窄的音位库存
为保证每个音节都能**一对一**落到汉字，音位库存收窄到下列可译集合（汉字表见 §2.5）：
- 声母（`Onset`）：零声母、`b p d t g k m n l r s z f v h sh ch j w y`。
- 元音（`Vowel`）：`a e i o u`（不含复合元音）。
- 韵尾（`Coda`）：无、`n r l s`。
- 音节结构（O'Leary 结构表中只含 C/V/F 的子集）：`CV`、`CVF`、`CVF?`、`C?V`、`C?VF`、`C?VF?`（`?` 表示可选，概率 1/2）。

每种语言从下列预设中各抽一项（均为 O'Leary 预设在上述库存内的投影）：
- 辅音集：极简 `p t k m n l s`；英语简 `p t k b d g m n l r s z sh ch`；皮拉罕式 `p t k m n h`；夏威夷式 `h k l m n p w`；格陵兰式 `p t k v s g r m n l y`；阿拉伯简 `t k d g m n s sh r f l w y h`；全集 `b p d t g k m n l r s z f v h sh ch j w y`。
- 元音集：`a e i o u`、`a i u`、`a e i u`、`a i o u`。
- 韵尾集：`n`、`n s`、`r l`、`s`、`n r l s`。
- 拉丁正字法（只影响拉丁转写，不影响汉字）：`sh` ∈ {`sh`, `sch`, `x`, `sj`}，`ch` ∈ {`ch`, `tch`, `c`, `tj`}。

### 2.3 音系限制（O'Leary `restricts` 的对应项）
拒绝含下列组合的词：同一辅音字母前后相接（韵尾 = 下一声母，或拉丁串中出现双写）；`s` 韵尾后接 `s/sh/z`；`r/l` 韵尾后接 `r/l`；`yi`、`wu` 音节。

### 2.4 构词与命名（O'Leary `getMorpheme` / `makeWord` / `getWord` / `makeName` 的单词版）
- `getMorpheme(key)`：在该键已有语素表长度 + `extras`（无键 10，有键 1）范围内均匀抽签；命中已有则复用，否则新造一个在全部语素表中都没出现过的音节。
- `makeWord(key)`：音节数在 `[min_syllables, max_syllables]` 均匀抽取，随机一个位置用键语素，其余用无键语素。
- `getWord(key)`：已有词表长度 + `extras`（无键 3，有键 2）抽签复用或新造（新词不得与该语言任何词表重复）。
- `makeName(key)`：单词名（O'Leary 的 50% 单词分支）。拒绝条件：拉丁长度不在 `[TOPONYM_MIN_LATIN_CHARS, TOPONYM_MAX_LATIN_CHARS]`；汉字长度不在 `[TOPONYM_MIN_ZH_CHARS, TOPONYM_MAX_ZH_CHARS]`；与该语言已有名互为子串（O'Leary 规则，拉丁形）；汉字形与全世界已发布名重复。
- 语义键：`Culture`（族名）、`Polity`（国名）、`Settlement`（城名）；M5b 增加 `River`、`Range`、`Sea`。
- 音节数：`min_syllables` ∈ {1, 2}（音节结构只有一种必选形态时 +1，O'Leary 同规则），`max_syllables = min_syllables + 1`，上限 3（O'Leary 为最多 6；收窄理由：汉字标注长度预算，见 §8 开放问题 1）。
- **有界终止**：每个 `makeName` 至多 `TOPONYM_MAX_NAME_ATTEMPTS` 次尝试，每次新造音节至多 `TOPONYM_MAX_SYLLABLE_ATTEMPTS` 次；音节库存耗尽时复用已有语素。全部尝试失败返回 `ToponymyGenerationError::NameSpaceExhausted`，不静默截断或加编号。

### 2.5 汉字音译（专名音译、通名意译）
- 依据：中国地名委员会《外国地名汉字译写通则》与 GB/T 17693.1-2008《外语地名汉字译写导则 英语》的原则——**专名音译、通名意译**，音译用字取自译音表常用字，避免生僻字与女性化用字（如用“纳/利/萨”而不用“娜/丽/莎”）。
- 切分：音译按读音而非语素切分——韵尾后接零声母音节时，韵尾读作下一音节的声母（`kal-a` → `ka-la` → 卡拉）。
- 映射：每个音节 → 汉字。`韵尾 = n` 用鼻音韵表（如 `kan → 坎`）；`韵尾 ∈ {r, l, s}` 用“开音节字 + 韵尾字”（`r/l → 尔`，`s → 斯`，如 `kal → 卡尔`）；零声母用元音字（`a → 阿` 等）。完整表格在 `src/world/human/toponymy/phonology.rs`，与音位库存同处，作为唯一事实源。
- 通名（意译词）不进 artifact，只在呈现层由本地化表追加：文化 → `人`（`瓦嫩人`）；政权、聚落不加通名（地图集惯例只标专名）；M5b 的河、山脉、海分别追加 `河`、`山脉`、`海`。
- 本表是按译音表惯例为 21 声母 × 5 元音 × 2 韵类构建的**简化表**，个别格子的具体用字属作者取舍（见 §8 开放问题 2）。

### 2.6 文化与语言的对应
- `Civilization` 模式：每个 `Culture` 一种语言；文化名、其为主体文化的政权名用该语言；聚落名用聚落所在格元的文化（M4 不变式保证存在）的语言——多民族政权内的异族地区保留本族地名。
- `Geographic` 模式：没有文化圈，因而**不生成任何地名**（三张名表均为空），与 M4 在该模式下发布空文化/政权表一致。实测依据：单一语言为全部约 460 个聚落命名会耗尽单词名空间（种子 `42` 实测 `NameSpaceExhausted`；40 种抽样语言的孤立容量为 150–1356 个名字），而“全世界一种语言”本身也没有成因依据。
- 随机数：每种语言一条独立的 `ChaCha8Rng` 流，种子为域分隔串、`root_seed` 与语言序号（`CultureId`）的 BLAKE3 摘要；全局去重按 `CultureId` 升序 → 实体编号升序顺序处理，保证跨运行、跨线程确定。

---

## 3. 权威契约（`src/world/human/toponymy/`）

### 3.1 `PlaceName`
- `latin: String`（首字母大写的拉丁转写）、`zh: String`（汉字音译专名）。

### 3.2 `ToponymySnapshot`
- `mode: HumanGeographyMode`
- `culture_names: Vec<PlaceName>`（按 `CultureId`）、`polity_names: Vec<PlaceName>`（按 `PolityId`）、`settlement_names: Vec<PlaceName>`（按 `SettlementId`）
- `civilization_fingerprint`、`settlement_routes_fingerprint`、`fingerprint`（BLAKE3，覆盖版本、模式、上游指纹与三张名表）。

### 3.3 不变式（`validate()` / `validate_against(civilization, settlement_routes)`）
1. 版本与指纹自洽。
2. `Civilization` 模式下名表长度分别等于上游文化、政权、聚落数；`Geographic` 模式下三张名表均为空。
3. 每个名字：拉丁形仅含 ASCII 字母、首字母大写、长度在界内；汉字形只含音译表用字、长度在界内。
4. 全部汉字形两两不同（跨类别唯一）。
5. 上游指纹与配对快照一致。

---

## 4. 呈现：标注候选（`src/view/map_labels.rs`）

### 4.1 候选生成（每次发布构建一次，投影无关）
- **面状标注（政权、文化）**：锚点取区域的**图上不可达极**——以区域边界格元（有邻格不属于该区域）为源、按 Voronoi 中心距做多源 Dijkstra，取距离最大的格元（并列取小编号）；与 Mapbox `polylabel`（Agafonkin 2016）同一思想，离散到真值格元图上。区域尺度 `extent_rad = 2·sqrt(A/π)/R`（等面积圆直径对应的球心角）。锚点经 `resolve_dry_anchors` 落到干地。
- **点状标注（聚落）**：复用 `PreparedHumanGlobeGeometry` 的聚落干地锚点（与标记同源）。
- 优先级（Imhof 1975：要素越重要越先排）：政权/文化按面积降序 → 首都 → 大都市 → 区域中心 → 城镇，同级按 `size_index` 降序、再按编号。

### 4.2 每帧放置（纯函数 `place_map_labels`）
- 输入：候选、视图投影闭包（2D 地图或 3D 可见半球）、`px_per_rad`、画布尺寸、图层可见性；输出：已放置标注的屏幕矩形、文字、样式与实体。
- **字宽**：标注只含 CJK 汉字，Noto Sans SC 汉字为等宽 1 em，故宽度 = 字数 × (字号 + 字距)，不依赖 GPU 字体测量，可单测且绘制与拾取共用。
- **面状标注字号**：字号按屏幕尺度 `extent_px = extent_rad · px_per_rad` 的固定比例取值，夹在 `[AREA_LABEL_MIN_FONT_PX, AREA_LABEL_MAX_FONT_PX]`，下限不低于首都字号（类型层级：面状名不低于城名，Imhof 1975）；只有字宽不超过 `extent_px` 时才显示（名字须落在区域内，Imhof 1975 面状注记原则）——缩小时小国名自然隐去、放大时逐个出现，不另设缩放阈值。面状标注依次尝试不可达极居中、上移一行、下移一行（Mapbox `text-variable-anchor` center/top/bottom）。
- **点状标注位置**：四角候选位（Christensen, Marks & Shieber 1995 的 4 位模型），按 Imhof 偏好先右上，再右下、左上、左下。
- **聚落缩放分级**：首都、大都市、区域中心始终参与竞争；城镇标注只在城镇标记完全不透明（`TOWN_MARKER_FULL_OPACITY_PX_PER_RAD`，与着色器淡入终点同值）后参与。
- **避让**：贪心放置 + 均匀网格碰撞索引（Mapbox GL `GridIndex` 同法）。顺序：首都与大都市标记框入索引 → 面状标注 → 区域中心与城镇标记框入索引 → 聚落标注；每个标注按候选位逐个尝试，第一处不碰撞者胜出，全部碰撞则丢弃。即面状名可以压过次要圆点但不压首都/大都市徽标（地图集惯例：大字面状注记叠印于次要符号之上），聚落名不压任何标记。
- **显隐**：`要素` 弹层新增 `地名标注` 开关（默认开）。聚落标注受 `聚落` 开关约束；`文化圈` 叠层开启且 `政权疆域` 叠层未开时标文化名（`瓦嫩人`），否则标政权名。

### 4.3 绘制与同源拾取
- `ui::spherical::paint_spherical_place_labels` 用 egui painter 在画布上绘制（与矿藏标注同一路径，2D/3D 共用），文字带浅色描边光晕；色值归 `src/view/palette.rs`。
- 绘制返回本帧放置结果，存入 `SphericalCanvasState`；下一帧 `pick_screen` 先查标注矩形：点中聚落名 → 选中该聚落；点中政权/文化名 → 选中锚点格元（检视栏随之显示该政权/文化）。拾取与显示使用同一份放置结果。
- 检视栏与悬停面板：政权行显示 `卡尔图罗（Kalturo）｜海权…`，文化行显示 `瓦嫩人（Vanen）｜河谷冲积…`，聚落详情首行显示名称。全部来自同一 `ToponymySnapshot`。
- 顺带合并重复事实源：`CultureArchetype::label_zh`（无调用者）与 `ui::spherical::culture_archetype_label` 文案不同，合并为前者（采用 UI 现行文案）。

---

### 4.4 修订：地图标注改用拉丁转写、城名分级与悬停显示（用户指令，2026-12-04）
- **地图文字**：地图上的全部标注改用拉丁转写，通名改为英文（`Nosunil River`、`Diziba Mountains`、`Schesbun Sea`、`Tuha Ocean`；族名只用专名 `Vanen`）；政权、文化与大洋名按地图集惯例全大写宽字距。检视栏与悬停面板保持“汉字（拉丁）”。通名中英文对照只在 `view::map_labels::GenericTerm` 一处定义。真值层产物不变，不升版本。
- **字宽**：拉丁字母不等宽，放置改用调用方提供的真实字体字宽（`egui` `Fonts::glyph_width`，与绘制同一字体），逐字记录中心、旋转角与字宽；碰撞与拾取都用旋转后字框的外接矩形。线状标注（河流、山脉）逐字沿切线旋转，整体保持自左向右。
- **城名缩小与缩放分级**：字号降为首都 12、大都市 11、区域中心 10、城镇 9.5 px（面状名下限随之降为 12 px，仍不低于首都）。首都与大都市始终参与放置；区域中心自 `REGIONAL_LABEL_MIN_PX_PER_RAD`（= `ROAD_LOCAL_FADE_START_PX_PER_RAD`，与支路同一细节层级出现）起参与；城镇仍以 `TOWN_MARKER_FULL_OPACITY_PX_PER_RAD` 为门槛。
- **悬停显示**：鼠标悬停任一聚落标记（与点击拾取同一命中判定 `settlement_at_screen`）而其名字未被放置时，在标记旁临时显示其名字（不参与避让、绘制于最上层）。
- 实拍（种子 `27276201`，二维全球视图）：只剩首都与大都市名，区域中心与城镇圆点不再挤满名字；拉丁字宽较大，全球视图下只有 1 个大洋名能完整落在洋面内（汉字时为 3 个），放大后出现更多。
- **国名/族名溢出回退**：全球视图下国家屏上等面积直径约 35–55 px，而最小字号的大写国名约 60–80 px，按“逐字落区”规则一个也放不下。故对政权与文化名增加回退：严格规则在各字号都失败后，以最小字号再试一次，要求中间字母与至少一半字母落在本区域内，其余字母只可落在海、荒野或无主边疆上，**不得压到另一政权（或另一文化）领土**。依据：Imhof (1975) 面状注记“尽量在区内，区小则可外延”的原则；小国名伸入相邻海面是常见地图集做法，而不入侵邻国保证名字归属无歧义。海与洋仍只用严格规则。实拍：全球视图下 26 个政权中 8 个显示国名（其余与城名、邻国冲突，放大后出现）。

### 4.5 修订：制图字族体系、深色底图配色与排版精修（用户指令，2026-12-05）
- **专用制图字族（SIL OFL 1.1）**：此前地图标注复用 UI 界面的 `NotoSansSC-Regular` 无衬线字族，拉丁字形厚重呆板、缺乏类别区分。现内嵌四款开源制图衬线体（见 `assets/fonts/README.md` 与 `OFL.txt`，通过 `egui::FontFamily::Name` 独立注册，不影响中文 UI）：
  - `Cinzel Regular`（罗马碑刻大写衬线，`MapLabelFont::DisplaySerif`）：政权、文化、山脉；
  - `EB Garamond Italic`（古典文艺复兴真斜体，`MapLabelFont::ItalicSerif`）：大洋、海、河流（水系用斜体衬线，Imhof 1975 / Brewer 2016 通用制图惯例）；
  - `Source Serif 4 Medium`（光学微调出版衬线，`MapLabelFont::SerifMedium`）：政权首都；
  - `Source Serif 4 Regular`（`MapLabelFont::Serif`）：大都市、区域中心、城镇。
- **消除发胀白边与深色底图配色**：Sekai 的阴影晕渲地形与深海等深线在亮/暗 UI 主题下均呈中深色调；原 8 方向不透明浅米色描边（`alpha = 215` 叠印近 100%）在深海与暗地貌上形成发胀贴纸感。改为各要素独立的 `PlaceLabelColors { ink, halo, shadow }`（SSOT 归 `src/view/palette.rs`）：采用柔和暖象牙/香槟金（政权、文化、首都、聚落）与雾蓝/水冰蓝（大洋、海、河流）浅色字墨，配合 4 向 `0.65 px` 半透明深褐/深海微晕与 `(0, 1.0)` 柔和投影；悬停未放置聚落时配半透明深底金边铭牌。
- **整行连字排版与海域双行堆叠**：水平标注（政权、文化、海、洋、聚落）由单字拆绘改为每行一个 `LayoutJob`（保留原生 TrueType 字距微调与 `extra_letter_spacing`），消除 `Pilil` 等逐字居中错位并降低绘制调用；大洋与边缘海在单行超宽时自动回退为居中双行堆叠（如 `GOHAGA` / `OCEAN`），并在严格落区判定中同时校验字框左右边缘。
- **呼吸间距与曲线注记防折角**：碰撞框外扩 `COLLISION_PADDING_PX`（拾取框保持紧贴字框），聚落标记间距放宽至 `POINT_LABEL_GAP_PX`；河流与山脉弯曲注记改用跨越单字宽度的弦切向平滑转角，并加入相邻字转角上限（`LINE_LABEL_MAX_TURN_RAD = 35°`）与最大倾角上限（`LINE_LABEL_MAX_TILT_RAD = 75°`），避开急弯河段。
- 实拍对比（种子 `27276201`，1776×1029 窗口，二维 Equal Earth 全球视图）：发胀白边消失，字形层级清晰；双行堆叠使 4 处大洋（`GOHAGA OCEAN`、`PASTIS OCEAN`、`HIRPU OCEAN`、`SESES OCEAN`）与 2 处边缘海（`Nurtel Sea`、`Pilil Sea`）在全球视图即可完整落入海域内。真值层产物不变，不升版本。

## 5. 常量（`src/world/human/constants.rs` 与 `src/view/`）
- 真值层：`HUMAN_TOPONYMY_MODEL_VERSION`、`TOPONYM_MIN_LATIN_CHARS = 4`、`TOPONYM_MAX_LATIN_CHARS = 12`（O'Leary 默认 5/12，下限放到 4 以容纳两字汉名）、`TOPONYM_MIN_ZH_CHARS = 2`、`TOPONYM_MAX_ZH_CHARS = 5`、`TOPONYM_MAX_NAME_ATTEMPTS`、`TOPONYM_MAX_SYLLABLE_ATTEMPTS`。
- 呈现层：面状标注字号比例与上下限、点状标注字号（按等级）、标记与文字间距、网格单元尺寸、`TOWN_MARKER_FULL_OPACITY_PX_PER_RAD`。属于制图样式先验，取值以规范种子实拍截图校核后钉定，记录在基线报告。

---

## 6. 验证与 UI 验收（M5a）

### 6.1 自动化（最小充分证据）
1. `world::human::toponymy`：音译表覆盖全部可译音节且每格为单个汉字；契约校验拒绝长度不符、非法字符、重名、指纹不符。
2. `generators::human::toponymy`：同种子同输入输出逐字相同；名字满足音系限制与长度界；同一语言的名字共享语素（键语素复用）——用一个小型合成文化表直测，不跑全链。
3. `view::map_labels`：放置结果两两不重叠且不压标记框；高优先级先占位；面状标注字宽超出区域时不显示；不可达极落在区域内部。
4. Release 规范种子探针（`#[ignore]`）：种子 `42`、`27276201` 双模式全链，记录名字数、样例与耗时。
5. 门禁：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo check --target wasm32-unknown-unknown --all-features --lib`。

### 6.2 用户 UI 验收步骤
1. `cargo run --release --bin sekai`，等待默认世界（`文明政权（M4）`）生成。
2. 全球视图：首都（深红）与大都市名紧贴符号、互不重叠；国名（疏排紫灰字）只在能完整落入国土时出现——默认全球视图下多数国家在屏上过小，滚轮放大后国名按国土大小逐个出现，且始终不越出国土、不压首都星标。
3. 首都、大都市名紧贴符号右上（拥挤时换位），互不重叠、不压符号；继续放大，城镇名出现。
4. `叠加` → 只开 `文化圈`：国名换为族名（`××人`）。
5. `要素` → 关 `地名标注`：所有标注消失；关 `聚落`：聚落名随符号消失。
6. 点击国名或城名：右侧检视栏显示对应政权/聚落，名称带拉丁转写。
7. 切 3D 球体：标注只出现在可见半球，旋转时不在背面残留；切 `纯地理（M2/M3）`：地名标注全部消失（该模式无文化圈，不生成地名）。
8. （M5b）全球视图下大洋名以宽字距蓝字落在开阔洋面；放大后边缘海名（`××海`）、山脉名（赭褐，沿山脉走向逐字排列）与大河名（蓝字，沿河道上方逐字排列、自左向右读）陆续出现；关闭 `要素 → 河流网络` 时河名随之消失。
9. （M5b）悬停陆地格元显示 `所在河流 / 所属山脉`，悬停洋面显示 `所属海域`；点击海名、山脉名、河名，检视栏显示对应要素行。

### 6.3 实测记录（M5a，Release，2026-12-04）
- 种子 `42`：21 文化 / 24 政权 / 398 聚落全部命名，M5 耗时 5.0 ms；单一文化最多需 50 个名字。
- 种子 `27276201`：22 / 26 / 413，10.5 ms；单一文化最多需 40 个名字。
- 实拍（种子 `27276201`，1776×1029 窗口，二维 Equal Earth 全球视图，地图约 750 px 宽）：首都、大都市、区域中心标注无重叠、不压符号；国家屏上等面积直径约 35–55 px，满足“落入国土”的国名在全球视图下很少（M5a 时 2 个；M5b 改为逐字落区后全球视图下为 0），放大后出现。首轮实拍中面状名不避让任何标记，出现国名压首都星标、且 11 px 国名小于 14 px 城名的层级倒置，据此改为上文的避让顺序与字号下限。
- 名字容量：40 种抽样语言（种子 `42`，语言序号 0–39）孤立连续造名直至耗尽，容量 150–1356，最小值约为实测最大需求的 3 倍。`NameSpaceExhausted` 仍保留为显式错误而非静默截断。

---

## 7. M5b：自然要素提取、命名与标注（修订 2026-12-04，取代原提纲）

### 7.1 要素提取（`src/generators/human/geofeatures.rs`，真值层 T）
- **大河干流**：河口段（`to_cell` 无出流）平均流量 ≥ `MAJOR_RIVER_DISCHARGE_M3_S`（沿用 M3a/M4 的大河事实源）的水系，自河口段起逐级上溯，每个汇流点选**汇水面积最大**的入流段（Hack 1957 主流定义；HydroSHEDS/HydroRIVERS `MAIN_RIV` 约定）。干流止于最后一个河道格元，不含受纳海/湖格元（多条河注入同一海格元，含入会使干流相交）。长度计入河口段。
- **山脉**：外露高程 ≥ `RANGE_MIN_ELEVATION_M`（2500 m）的陆地格元的陆邻连通分量。依据 Kapos et al. (2000, UNEP-WCMC) 山地分级：1–3 级（≥2500 m）不含坡度或局地起伏判据，是唯一可在约 120 km 真值格距上直接判定的级别；4–6 级依赖 7 km 半径内坡度/局地高差，属未解析细节。已知局限：≥2500 m 的高原同样计为山脉（区分山脉与高原需亚格元坡度，留作开放问题 5）。
- **海与洋**：洋面格元按“离岸距离场”做分水岭分割（Vincent & Soille 1991），以持久性合并（Edelsbrunner, Letscher & Zomorodian 2002）去噪：两个盆地在鞍点（离岸距离 `s`）相遇时，若 `s ≥ SEA_PERSISTENCE_RATIO · p_low`（`p_low` 为较低盆地的峰值离岸距离）则合并——海峡半宽相对盆地内半径越窄，越保留为独立边缘海，与 IHO S-23（1953）以海峡、岬角连线划界的思路一致。面积 ≥ `OCEAN_MIN_AREA_KM2`（北冰洋 15.558 × 10⁶ km²，IHO 最小的洋；Eakins & Sharman 2010 ETOPO1）者为“洋”，其余为“海”。
- **可解析下限**：干流、山脉、海域均须至少 `NAMED_FEATURE_MIN_CELLS`（4）个真值格元；更小者方向与范围在真值层 T 上未解析（2026-11-03 真值范围裁定），不命名。
- 离岸距离与标注锚点共用 `world::spatial::boundary_distance_m`（同一多源 Dijkstra，唯一实现）。

### 7.2 命名
- 语义键 `River`、`Range`、`Sea`；通名意译在呈现层追加：`河`、`山脉`、`海`/`洋`。
- 语言：以文化格元为种子在全格元图上做图上 Voronoi 划分（`world::spatial::nearest_label`），要素取其格元中**最近文化**的众数（并列取小编号）的语言——荒野与外海要素得名于最近民族（外名惯例）。
- 契约（`ToponymySnapshot`，`HUMAN_TOPONYMY_MODEL_VERSION = 2`）新增 `NamedRiver { name, cells(源→河口), mouth_discharge_m3_s, length_km }`、`NamedRange { name, cells, area_km2, max_elevation_m }`、`NamedWaterBody { name, kind, cells, area_km2, pole_cell }`；派生每格查找表 `river_at / range_at / water_body_at`。新增不变式：同表要素格元互不相交、格元在界内、干流 ≥ 2 格、度量有限为正、海域峰值格属于该海域；`validate_against(atlas, …)` 另验证山脉全为陆格、海域全为海格、格元数与地表一致。指纹覆盖全部要素。

### 7.3 标注
- 统一为**逐字定位**：放置结果是每个字的中心（`PlacedMapLabels.glyph_centers`），绘制与拾取共用；拾取按逐字框命中。
- **面状（政权/文化/海/洋）**：字须**逐字落在本区域格元上**（Imhof 1975“面状名在区内”的直接判定；由画布点→真值格元的定位器检验），并在可见地表内。字号由等面积直径给出后，若无合格布局，按 `AREA_LABEL_FONT_STEP` 逐级缩小至下限；锚点依次试中心、上、下、左、右（Mapbox `text-variable-anchor`）。洋名字距最宽。
- **线状（河流、山脉）**：屈曲字列——字头朝上、逐字沿线排布（GB/T 20257.1-2017 国家基本比例尺地图图式对线状地物注记的排列方式）；阅读方向自左向右（陡峭时自上而下）；河名偏移到河道上方一侧，山脉名沿主轴居中。河流路径为干流格元中心经 `RIVER_LABEL_SMOOTHING_PASSES` 次锚定球面 Chaikin 平滑；山脉主轴为成员格元在质心切平面上按面积加权的主成分方向所成大圆弧。整段字长不超过可见线长的 `LINE_LABEL_MAX_SPAN_FRACTION`，候选中心位于 0.5/0.3/0.7 处。
- **放置次序**：首都/大都市标记（障碍）→ 政权或文化名 → 海与洋 → 山脉 → 其余标记（障碍）→ 聚落名 → 河名。河名仅在“河流网络”图层可见时参与。
- **配色**（`view::palette`）：水系蓝（河、海、洋，按地图集惯例）、山脉赭褐。
- **检视**：悬停/选中格元时显示 `所在河流`（干流长度、河口流量）、`所属山脉`（面积、最高格元高程）、`所属海域`（面积）。点击要素名选中其锚点格元（河流取干流中点格、山脉取最近质心格、海域取峰值格）。

### 7.4 实测（Release，2026-12-04）
| 量 | 种子 `42` | 种子 `27276201` |
|---|---|---|
| 命名大河（≥ 4 格） | 161（未设格数下限时 381） | 202（397） |
| 山脉 | 17（最大 2.22 × 10⁶ km²） | 18（最大 3.89 × 10⁶ km²） |
| 海/洋 | 34（洋 5） | 19（洋 4） |
| 单一文化最多需名 | 71 | 61 |
| M5 总耗时 | 28.6 ms | 30.9 ms |

- 名字容量：单一语言最多需 71 个名字，低于 40 种抽样语言孤立容量的最小值 150（约 2.1 倍余量）。
- 山脉阈值对照：≥2500 m 占陆地 4.7% / 6.1%；以 1500 m + 局地高差 ≥ 500 m 为判据时为 9.8% / 13.6% 且出现跨大陆的超大连通块，故不采用。
- 持久性比率对照（海域数，种子 42 / 27276201）：0.4 → 39/16（边缘海被并入大洋），0.55 → 49/25，0.7 → 62/35，0.85 → 99/58（大洋碎裂）。
- 实拍（种子 `27276201`，二维 Equal Earth 全球视图）：首轮仅按等面积直径定字号时，洋名越出投影轮廓、海名压到陆地；改为逐字落区 + 字号回退后，三处洋名完整落在开阔洋面内，且不越出地图。

## 8. 开放问题（交用户裁定）
1. **名字长度**：O'Leary 原方法单词最多 6 音节；本规格上限 3 音节、汉字 2–5 字，以控制地图标注长度。若希望更长、更“异域”的名字，可放宽。
2. **音译用字**：§2.5 表为按《外国地名汉字译写通则》惯例构建的简化表，非逐格照录国标译音表；个别用字（如 `gin/kin` 都作 `金`）可按用户偏好调整，调整需升 `HUMAN_TOPONYMY_MODEL_VERSION`。
3. **政权通名**：本轮国名只标专名（地图集惯例）。若需要“王国 / 帝国 / 汗国”等政体通名，需先有政体形态的成因模型（M4 未产出），留待后续。
4. **海域持久性比率** `SEA_PERSISTENCE_RATIO = 0.55`：没有直接对口的出处，是按实测海域数在“大洋碎裂”与“边缘海被吞并”之间选取的作者先验（对照见 §7.4）。希望海更多或更少可调，调整需升 `HUMAN_TOPONYMY_MODEL_VERSION`。
5. **山脉与高原**：≥2500 m 的高原也会被命名为“山脉”。区分二者需要亚格元坡度（Kapos 4–6 级判据），属区域嵌套精化范畴。

---

## 9. 每项承重技术的出处

| 承重技术 | 出处 | 代码落点 |
|---|---|---|
| 每文化随机音系 + 语素复用造词 | O'Leary (2015) *Generating fantasy maps*；`mewo2/naming-language`（MIT）`makeRandomLanguage` / `getMorpheme` / `getWord` / `makeName` | `generators::human::toponymy` |
| 音位库存预设、音系限制 | 同上（consonant / vowel / final 预设与 `restricts`），投影到可译库存 | `world::human::toponymy::phonology` |
| 专名音译、通名意译；译音用字；按读音切分 | 中国地名委员会《外国地名汉字译写通则》；GB/T 17693.1-2008《外语地名汉字译写导则 英语》 | `world::human::toponymy::phonology` |
| 面状注记锚点（不可达极） | Agafonkin (2016) Mapbox `polylabel`；离散到格元图的多源 Dijkstra | `view::map_labels` |
| 注记按重要性排序、面状注记落在区域内、点注记右上优先 | Imhof (1975) *Positioning names on maps*, The American Cartographer 2(2) | `view::map_labels` |
| 点注记 4 位候选模型、贪心放置 | Christensen, Marks & Shieber (1995) *An empirical study of algorithms for point-feature label placement*, ACM TOG 14(3) | `view::map_labels` |
| 网格碰撞索引 | Mapbox GL JS `GridIndex`（符号碰撞检测） | `view::map_labels` |
| 文化—语言对应、多民族政权保留本族地名 | M4 `cell_culture`（规格 §2.1）；Azgaar FMG 按文化名库命名聚落的做法 | `generators::human::toponymy` |
| 干流按最大汇水面积上溯 | Hack (1957) *Studies of longitudinal stream profiles in Virginia and Maryland*, USGS PP 294-B；HydroSHEDS/HydroRIVERS `MAIN_RIV` | `geofeatures::extract_main_stems` |
| 山脉高程判据 ≥ 2500 m | Kapos, Rhind, Edwards, Price & Ravilious (2000) UNEP-WCMC 山地分级 1–3 级 | `RANGE_MIN_ELEVATION_M` |
| 离岸距离分水岭 + 持久性合并划分海域 | Vincent & Soille (1991) *Watersheds in digital spaces*, IEEE TPAMI 13(6)；Edelsbrunner, Letscher & Zomorodian (2002) *Topological persistence and simplification*；IHO S-23 (1953) 以海峡划界思路 | `geofeatures::segment_ocean_basins`、`SEA_PERSISTENCE_RATIO` |
| 洋/海面积分界 | Eakins & Sharman (2010) *Volumes of the World's Oceans from ETOPO1*（北冰洋 15.558 × 10⁶ km²） | `OCEAN_MIN_AREA_KM2` |
| 外名取最近民族 | 图上 Voronoi（多源 Dijkstra）最近种子划分 | `world::spatial::nearest_label` |
| 线状注记屈曲字列、字头朝上 | GB/T 20257.1-2017《国家基本比例尺地图图式 第1部分》注记排列 | `view::map_labels::place_line_label` |
| 山脉注记沿主轴 | 面积加权主成分分析（切平面 PCA） | `view::map_labels::range_axis` |
| 制图衬线/斜体字族分工与深色底图微晕配色 | Imhof (1975)；Brewer (2016) *Designing Better Maps* Ch. 5；SIL OFL 1.1 字体（Cinzel / EB Garamond / Source Serif 4） | `view::map_labels::MapLabelFont`、`view::palette::place_label_colors`、`app::setup_fonts` |
| 弯曲注记弦切向平滑与转角门限 | Imhof (1975) 河流平滑段注记原则；Mapbox GL `text-max-angle` | `view::map_labels::place_line_label` |
