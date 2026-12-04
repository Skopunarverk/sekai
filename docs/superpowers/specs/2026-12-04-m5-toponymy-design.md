# Sekai 人文地理层 M5 设计规格：程序化地名与地图标注

日期：2026-12-04  
状态：M5a 已定稿（实施中）；M5b 为提纲，实施前以修订条目补全  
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

### 6.3 实测记录（M5a，Release，2026-12-04）
- 种子 `42`：21 文化 / 24 政权 / 398 聚落全部命名，M5 耗时 5.0 ms；单一文化最多需 50 个名字。
- 种子 `27276201`：22 / 26 / 413，10.5 ms；单一文化最多需 40 个名字。
- 实拍（种子 `27276201`，1776×1029 窗口，二维 Equal Earth 全球视图，地图约 750 px 宽）：首都、大都市、区域中心标注无重叠、不压符号；国家屏上等面积直径约 35–55 px，仅 2 个国名满足“落入国土”而显示。首轮实拍中面状名不避让任何标记，出现国名压首都星标、且 11 px 国名小于 14 px 城名的层级倒置，据此改为上文的避让顺序与字号下限。
- 名字容量：40 种抽样语言（种子 `42`，语言序号 0–39）孤立连续造名直至耗尽，容量 150–1356，最小值约为实测最大需求的 3 倍。`NameSpaceExhausted` 仍保留为显式错误而非静默截断。

---

## 7. M5b 提纲（实施前以修订条目补全）
- **大河干流**：从河口沿最大流量支流上溯得到干流（主干按流量选支，同 HydroSHEDS `MAIN_RIV` / USGS NHD 干流约定），只取河口流量 ≥ `MAJOR_RIVER_DISCHARGE_M3_S` 的水系；以干流途经最长的文化（无则最近文化）的语言命名，键 `River`；标注沿干流中段切线方向旋转排字，水系蓝色。
- **山脉**：高耸地形格元的连通分量（判据与阈值先测后钉，候选依据 Meybeck et al. 2001 的山地起伏分类或 Körner et al. 2011 GMBA 山地定义），面积下限过滤；键 `Range`；标注沿分量主轴方向排字。
- **海域**：洋面格元按 IHO《Limits of Oceans and Seas》（S-23, 1953）的“大洋 / 边缘海”思路划分——以海岸与海峡收窄处为界的半封闭水域为海，其余为洋；判据先测后钉；键 `Sea`，通名 `海` / `洋`。
- 就近文化：以文化格元为源在格元图上做多源 BFS，得到每格最近文化，荒野与外海要素用其语言命名（外名惯例）。
- `HUMAN_TOPONYMY_MODEL_VERSION` 升至 2。

---

## 8. 开放问题（交用户裁定）
1. **名字长度**：O'Leary 原方法单词最多 6 音节；本规格上限 3 音节、汉字 2–5 字，以控制地图标注长度。若希望更长、更“异域”的名字，可放宽。
2. **音译用字**：§2.5 表为按《外国地名汉字译写通则》惯例构建的简化表，非逐格照录国标译音表；个别用字（如 `gin/kin` 都作 `金`）可按用户偏好调整，调整需升 `HUMAN_TOPONYMY_MODEL_VERSION`。
3. **政权通名**：本轮国名只标专名（地图集惯例）。若需要“王国 / 帝国 / 汗国”等政体通名，需先有政体形态的成因模型（M4 未产出），留待后续。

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
