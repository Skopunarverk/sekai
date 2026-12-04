# Sekai 人文地理层 M4 设计规格：轻量文明、文化圈与国家政权驱动

日期：2026-12-03  
状态：已定稿并实施交付  
分支：`research/cities-and-roads`  
前置文档：
- [AGENTS.md](../../../AGENTS.md)
- [2026-11-03-world-truth-scope-design.md](./2026-11-03-world-truth-scope-design.md)（单层真值 T + 纯呈现 LOD）
- [2026-12-02-cities-and-roads-research.md](./2026-12-02-cities-and-roads-research.md)（Azgaar & Civ Atlas 源码剖析）
- [2026-12-02-cities-and-roads-m1-m2-design.md](./2026-12-02-cities-and-roads-m1-m2-design.md)（M1+M2 已冻结规格）
- [2026-12-03-m3a-water-transport-design.md](./2026-12-03-m3a-water-transport-design.md)（M3a 水运与多式联运规格）
- [2026-12-03-m4-civilization-baseline.md](../measurements/2026-12-03-m4-civilization-baseline.md)（种子 `42`、`27276201` M4 基线与双模式实测）

---

## 1. 目标、边界与版本策略

本规格定义 Sekai 人文地理层 **M4（自然州 → 气候文化圈 → 主权政权 → 文明驱动的聚落与多式联运路网 + 双视图 UI 同步交付）** 的权威契约、算法、呈现、配方版本与验收标准。

### 1.1 范围与显式边界
- **零侵入自然管线与 M1 底座**：不改动 `AtlasTerrainSnapshot`、`HabitatSnapshot` 的物理语义与生成算法，`HUMAN_HABITAT_MODEL_VERSION` 维持 `1`。
- **正交双模式切换（默认文明，保留纯地理基线）**：引入 `HumanGeographyMode::{Civilization, Geographic}`（默认 `Civilization`）。在 `Geographic` 模式下，`CivilizationStage` 以零成本旁路输出空 `CivilizationSnapshot`，下游 `SettlementRouteStage` 保持纯地理 M2/M3a 行为；在 `Civilization` 模式下，文明层以三项正交物理耦合输入驱动既有 M2/M3a 求解器，**不复制第二套寻路或 Brandes 实现**。
- **阶段与工程文件版本提升（遵守 `AGENTS.md` 改变产物必须升版本）**：
  - 新增 `CivilizationStage`（`HUMAN_CIVILIZATION_MODEL_VERSION = 1`），接入 `civ_atlas_world_graph()` 位于 `HabitatStage` 与 `SettlementRouteStage` 之间；
  - `HUMAN_SETTLEMENT_ROUTES_MODEL_VERSION` 从 `2` 升至 **`3`**（新增 `Settlement.{is_capital, culture_id, polity_id}`、`RouteSegment.crosses_border` 与 `SettlementRouteSnapshot.civilization_fingerprint`）；
  - `PROJECT_FORMAT_VERSION` 从 `3` 升至 **`4`**（将 `AuthorInputs.human_mode` 写入规范载荷与 `terrain_recipe_id()`，同时完整兼容 V1/V2/V3 历史工程文件与既有校验和）；
  - 矿藏目录仍保持两级配方隔离，编辑矿藏不触发地形或文明重建。
- **单层真值 T 承诺**：自然州、文化圈、政权疆域与国界拓扑均定义在真值层 T（~34k Voronoi 网格）上，体现宏观自然地理分区与前工业国家控制边界；小于真值格距的飞地城邦、微小岛屿主权或局部界碑属于未解析细节。
- **轻量边界（不做完整历史演进或命名引擎）**：M4 只求解一次生成结束时原子发布的当前态文明格局（无多纪元时间轨迹、无历史战争日志）；实体以稳定编号与生态/政治属性呈现（`政权 #id`、`文化 #id（生态原型）`、`自然州 #id`），不引入随机地名生成器。

---

## 2. 权威契约与校验不变式（`src/world/human/`）

### 2.1 `CivilizationSnapshot`（`src/world/human/civilization.rs`）
- `mode: HumanGeographyMode`（`Civilization = 1` / `Geographic = 0`）
- `regions: Vec<NaturalRegion>`、`cultures: Vec<Culture>`、`polities: Vec<Polity>`
- `cell_region: Vec<Option<RegionId>>`、`cell_culture: Vec<Option<CultureId>>`、`cell_polity: Vec<Option<PolityId>>`（长度严格等于 `surface.cells().len()`）
- `habitat_fingerprint: [u8; 32]`（绑定上游 `HabitatSnapshot` 指纹）
- `fingerprint: [u8; 32]`（覆盖版本、模式、三表全部公开字段与三张格元归属映射的 BLAKE3 摘要）
- `CultureArchetype`（`#[repr(u8)]`）：`Agrarian`、`Nomadic`、`Highland`、`Riverine`、`Lacustrine`、`Maritime`、`Woodland`。

### 2.2 强不变式（`validate()` & `validate_against()`）
1. **模式一致性**：`Geographic` 模式下三表与全部格元归属必须为空；`Civilization` 模式下，所有可归属非冰盖干陆格均对应有效 `RegionId`，海洋格三项归属必须为 `None`。
2. **层级包含关系**：任意格元若 `cell_polity[i].is_some()`，则必须同时满足 `cell_culture[i].is_some()` 与 `cell_region[i].is_some()`（严禁主权政权悬空覆盖无人荒野）。
3. **单连通自然州**：`validate_against(atlas, habitat)` 对每个 `NaturalRegion` 做陆邻 BFS，验证其格元集合严格构成**单个连通分量**（0 碎裂飞地）。
4. **聚落-文明跨层一致（`SettlementRouteSnapshot::validate_against(atlas, habitat, civilization)`）**：
   - `civilization_fingerprint == civilization.fingerprint()`；
   - 在 `Civilization` 模式下：
     - 任意聚落所在格元必须满足 `cell_culture[cell].is_some()`（严禁聚落落入无人荒野）；
     - 任意聚落的 `culture_id` / `polity_id` 必须与 `civilization` 格元归属完全一致；
     - 每个 `Polity.capital_cell` 必须有且仅有一座对应聚落，且 `is_capital == true`；所有 `is_capital == true` 的聚落必须一一对应某政权首都。

---

## 3. 三阶段文明算法与耦合机制（`src/generators/human/`）

全部数值常量集中于 `src/world/human/constants.rs`（SSOT），所有排序与并列打破均使用确定性索引键，保证跨线程/跨运行 100% 确定性。

### 3.1 阶段一：~900 自然地理州（`NaturalRegion`）
- **种子选取**：在全部非海洋陆地格（按宜居度降序 + 确定性次序）上采用随宜居度自适应缩放的球面泊松圆盘间距（基半径 `REGION_BASE_RADIUS_KM`，按 `REGION_RADIUS_SCALE_MIN..=REGION_RADIUS_SCALE_MAX` 缩放）选出州核；若局部陆块不足则放宽间距补全，确保孤立海岛陆块亦有自然州覆盖。
- **地形阻隔多源 Dijkstra**：以陆邻静态地形旅行代价为基权，叠加跨大河（`MAJOR_RIVER_DISCHARGE_M3_S` × `REGION_MAJOR_RIVER_PENALTY`）与跨气候植被群落转变（`REGION_BIOME_CHANGE_PENALTY`）的阻隔倍率，令自然州边界自动贴合山脊、大河与生态带。
- **两轮 Azgaar 边界规整 + 严格单连通清理**：沿用 Azgaar `normalize` 多数邻州平滑（`REGION_NORMALIZE_PASSES` 轮），随后对每个州检查陆邻连通分量，保留包含州核的主分量并将任何被截断的碎格重新并入最近相邻自然州，使 `validate_against()` 的单连通校验恒成立。
- **州级邻接图**：汇总陆邻边（含中位地形代价、是否跨大河）以及有限跳数（`REGION_SEA_HOP_MAX_STEPS`、窄海峡门槛 `REGION_NARROW_STRAIT_MAX_STEPS`）的不冻近海跨海邻接边（供海权文化与政权越海投射）。

### 3.2 阶段二：气候约束生态文化圈（`Culture`）
- **文化发源地**：在满足 `mean_habitability >= CULTURE_HEARTH_MIN_HABITABILITY` 的自然州中按宜居面积配额（`CULTURE_HEARTH_AREA_PER_CULTURE_KM2`）与最小球面间距（`CULTURE_HEARTH_MIN_SPACING_KM`）选取发源州，依据发源格元（`hearth_cell`）自身大河/良港属性、年均温、降水、植被与高程（`CULTURE_HIGHLAND_MIN_ELEVATION_M`）归类为 7 类 `CultureArchetype`。
- **气候带扩散模型（Turchin et al. 2006 / Civ Atlas）**：在自然州邻接图上运行多源 Dijkstra 文化扩张，叠加东西向易扩、南北向受阻的温度惩罚：当目标州年均温与发源地之差 $|\Delta T| > \text{CULTURE\_CLIMATE\_TOLERANCE\_C}$ 时，每偏离 `CULTURE_CLIMATE_DOUBLING_STEP_C` 扩张代价翻倍，叠加干旱与越海阻尼；超过上限 `CULTURE_MAX_EXPANSION_COST_KM` 或宜居度低于 `CULTURE_SETTLED_MIN_HABITABILITY` 的州不被任何文化占据，自然留出极地/沙漠/严寒高山**无人荒野**（`settled_mask`）。
- **Welsh-Powell 16 色图着色**：对文化邻接图按度数降序运行 Welsh-Powell 贪心着色，映射到 `CIVILIZATION_PALETTE_SLOTS` 槽位，实测两颗规范种子邻接撞色均为 `0`。

### 3.3 阶段三：Boulding 衰减主权政权（`Polity`）
- **首都选址**：在已定居自然州（`culture.is_some()` 且 `mean_habitability >= POLITY_CAPITAL_MIN_HABITABILITY`）中，按定居宜居面积配额（`POLITY_AREA_PER_CAPITAL_KM2`）与最小球面间距（`POLITY_CAPITAL_MIN_SPACING_KM`）选出政权首都；当首都格元本身具备天然良港属性或所属主导文化为 `Maritime` 时，标为海权政权（`is_maritime = true`，享降低的跨海投射摩擦）。
- **Boulding 权力投射衰减与跨文化摩擦（Boulding 1962 / Civ Atlas）**：
  - 政权从首都沿州图扩张时，单步统治代价乘以距首都球面距离的指数损耗梯度 $\exp(d_{\text{cap}} / \text{POLITY\_REACH\_KM})$；
  - 跨越非主导文化圈的自然州施加 `POLITY_FOREIGN_CULTURE_PENALTY` 治理摩擦；
  - **边际收益门控 `wants(polity, region)`**：只有当候选自然州的宜居与连通价值足以覆盖当前扩张边际成本（达到 `POLITY_MIN_CLAIM_VALUE_PER_REACH` 且累计统治代价不超过 `POLITY_MAX_GOVERNANCE_COST_KM`）时才纳入疆域，否则留作**部落／无主边疆**。
- **疆域规整、孤立飞地剪除与 16 色着色**：执行温和边界平滑与主权连通性检查（陆权按陆邻、海权允许有限海跳），剪除脱离首都主体的不可维持孤立飞地并退还边疆或并入邻国，随后运行 Welsh-Powell 16 色图着色确保任意相邻政权不共用填充色相。

### 3.4 对既有 M2/M3a 求解器的三条正交耦合
在 `HumanGeographyMode::Civilization` 下，`SettlementRouteStage` 消费 `CivilizationArtifact` 并仅施加三条清晰、有物理/制度依据的耦合：
1. **荒野屏蔽与国都锚定（`settlements.rs`）**：先将全部 `Polity.capital_cell` 锁定为首批必选锚点（`is_capital = true`、`is_major = true`），再在 `settled_mask`（`cell_culture.is_some()`）内执行原有泊松圆盘选址与关隘镇选址；
2. **陆路跨境摩擦（`generators/human/mod.rs`）**：对跨越不同政权（或政权与边疆）的陆地邻接边施加 `POLITY_BORDER_CROSSING_PENALTY = 1.45×` 关税/边防阻力（纯地理模式为 `1.0×`），驱动路网优先形成国内辐射干线并通过关隘/商道节点选择性跨境；
3. **实体归属与跨境标记（`gravity.rs`）**：透传 `is_capital`、`culture_id`、`polity_id` 至 `Settlement`，并为跨越不同政权/边疆的陆路及跨政权海运段标记 `RouteSegment.crosses_border = true`（不改写 Brandes 能量守恒方程，不人为拔高首都经济等级）。

---

## 4. 呈现层、GPU 与 UI 同步交付

### 4.1 细床干地透明叠加（`src/app/composite_overlay.rs`）
- 新增 `CompositeOverlayLayer::{Polities, Cultures, NaturalRegions}`（`is_land_only() == true`），仅写入每格 4 槽 RGBA 表的槽位 0（`DryLand`）。
- 海洋与湖泊保持完全透明，细床放大海岸线、岛屿、湖泊与地形晕渲山体完整保留、零溢色；在 `Polities` 叠层中，无主部落边疆施以极低饱和度的柔和羊皮纸底色（`POLITY_TRIBAL_FRONTIER_TINT_LINEAR`），无人荒野保持纯裸地形以便一眼分辨疆域、边疆与荒野。
- 复用 `POLITY_ATLAS_PALETTE`（16 色柔和地图集色板，SSOT 位于 `src/view/palette.rs`），不向 `FieldRegistry` 膨胀动态多类别字段。

### 4.2 矢量国界线与国都星标（`src/view/human_overlay.rs` + `assets/shaders/spherical_field.wgsl` + `src/gpu/spherical/`）
- **Voronoi 对偶边链式国界**：提取相邻陆地格之间政权归属相异的 Voronoi 对偶边，分为**国际国界**（双方均有政权，`PolityBorder`，深梅墨实线配柔亮描边）与**边疆界**（一侧政权一侧部落/荒野，`FrontierBorder`，赭褐虚线）；在度 `!= 2` 的三岔界点锁定锚点后执行 1 轮球面 Chaikin 柔化，经 `project_spherical_arc_split_at_seam` 完成 `±π` 经线切分。
- **零新增渲染管线**：复用现有 `road_map_pipeline` / `road_globe_pipeline`（扩展 `HumanRoadLodTier::{PolityBorder = 7, FrontierBorder = 8}` 与虚线样式 `dash_style == 4u`），新增独立缓冲 `border_map_buffer` / `border_globe_buffer`，由 `borders_visible` 独立开关控制，绘制次序位于**自然河流之后、水运与陆路之前**。
- **国都五角星徽标**：扩展 `HumanMarkerShape::CapitalStar = 4`，在 `fs_marker` 片段着色器以解析极坐标五角星 SDF 绘制深红徽章 + 鎏金五角星，渲染层级高于 `Metropolis`，2D 地图与 3D 球体同源一致。

### 4.3 UI 交互与同源检视（`src/app/atlas_display.rs` + `src/ui/spherical.rs`）
- **生成参数面板**：新增「人文生成模式」下拉框（`文明政权（M4）` / `纯地理（M2/M3）`），切换即更新 `terrain_recipe_id()` 并重建世界；摘要卡新增 `自然州 / 文化 / 政权` 统计行。
- **顶部工具栏与浮层**：新增 `政权`、`文化` 一键快捷视图芯片；「叠加」弹层置顶「人文与文明（M4）」分组（`政权疆域`、`文化圈`、`自然地理州`）；「要素」弹层新增 `国界线（国际·边疆）` 独立开关。
- **图例与右侧同源检视**：浮动图例动态显示 `国界线`、`边疆界` 与 `国都` 五星图例；悬停面板与实体检查器均由已发布 `CivilizationSnapshot` 同源驱动，支持读取格元所属自然州/文化（含生态原型与发源均温）/政权（海权或陆权、首都格元、州数），聚落展示 `国都` 标记与政治归属，路线展示 `跨国界／边疆通道` 或 `政权 #id 境内`。

---

## 5. 每项承重技术的出处

| 承重技术 | 学术 / 工业出处 | 代码落点与常量 |
|---|---|---|
| 地形/河网/群落阻隔自然州分区 + 两轮多数邻域边界平滑 | Azgaar's Fantasy Map Generator `d28e477`（`modules/burgs-and-states.js` `normalize`）与 Voronoi 权重扩张 | `src/generators/human/civilization.rs`；`REGION_*` |
| 气候温度梯度文化扩散（`|\Delta T| > 6 °C` 起每 `5 °C` 代价翻倍，东西向易扩轴） | Turchin, Adams & Hall (2006) *East-West Orientation of Historical Empires and Modern States*；Civ Atlas `4b66a21` 文化扩散模型 | `CULTURE_CLIMATE_TOLERANCE_C`、`CULTURE_CLIMATE_DOUBLING_STEP_C`、`CULTURE_MAX_EXPANSION_COST_KM` |
| 政权权力投射指数衰减梯度（Loss-of-Strength Gradient） | Boulding (1962) *Conflict and Defense* | `POLITY_REACH_KM`、`POLITY_MAX_GOVERNANCE_COST_KM` |
| 跨文化治理摩擦（`2.5×`）与 `wants()` 边际收益留白（部落边疆） | Civ Atlas `4b66a21`（国家扩张 `wants` 收益门控与跨文化系数 `2.5`） | `POLITY_FOREIGN_CULTURE_PENALTY`、`POLITY_MIN_CLAIM_VALUE_PER_REACH` |
| 政权/文化 16 色无冲突地图着色 | Welsh & Powell (1967) *An upper bound for the chromatic number of a graph* | `CIVILIZATION_PALETTE_SLOTS`、`POLITY_ATLAS_PALETTE` |
| 锚定三岔界点的球面国界柔化 | Chaikin (1974) *An algorithm for high-speed curve generation* | `view::human_overlay::build_polity_border_polylines`、`anchored_spherical_chaikin` |
| 陆路跨境摩擦与既有 M2/M3a 多式联运引力耦合 | ORBIS（Scheidel 2014）多式联运 + Brandes (2001) 逆序引力流（复用既有 M2/M3a SSOT） | `POLITY_BORDER_CROSSING_PENALTY` |

> **作者先验与默认风格裁定**：规模配额常量（`REGION_BASE_RADIUS_KM`、`CULTURE_HEARTH_AREA_PER_CULTURE_KM2`、`POLITY_AREA_PER_CAPITAL_KM2`）与跨境摩擦倍率（`POLITY_BORDER_CROSSING_PENALTY`）属于前工业行星地图集尺度的作者先验参数，已通过规范种子 `42` 与 `27276201` 的 Release 实测确认处于合理宏观包络（见基线报告 §2–§3），不冒充普适物理定律。2026-12-04 用户复核实拍截图后裁定保持当前「古典边疆留白（政权实控 + 部落无主边疆 + 无人荒野）」作为 M4 默认风格。

---

## 6. 最小充分验证矩阵与用户 UI 验收步骤

### 6.1 自动化验证（最小充分证据）
1. **契约与不变量单测（`world::human::civilization`、`world::human::routes`）**：验证指纹确定性、拒绝荒野上存在政权、`Geographic` 模式非空拒收、单连通自然州校验失败拦截、荒野聚落与缺国都拦截。
2. **配方与版本兼容单测（`app::authoring`、`app::project_file`）**：验证 V4 工程文件往返校验、V2/V3 历史工程向后兼容、`human_mode` 切换变更 `terrain_recipe_id()` 且修改矿藏不变更地形配方 ID。
3. **呈现与边界单测（`view::human_overlay`、`app::composite_overlay`）**：验证国界对偶边提取/三岔锚定与干地专属叠层槽位（海洋零溢色）。
4. **Release 规范语料实测（`m4_civilization_baseline_probe` & `m1_m2_release_verification_on_canonical_seeds`）**：双种子双模式全链校验与耗时确认。
5. **CI 门禁**：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo check --target wasm32-unknown-unknown --all-features --lib`。

### 6.2 用户 UI 验收步骤
1. 启动桌面应用：`cargo run --release --bin sekai`，等待默认世界生成完成（默认处于 `文明政权（M4）` 模式）。
2. 在左侧面板摘要卡确认出现 `自然州 / 文化 / 政权` 计数行（约 `865–907` 州、`21–22` 文化、`24–26` 政权）。
3. 点击顶部工具栏 **`政权`** 快捷芯片，确认陆地呈现无撞色柔和半透明政权填色、海洋与湖泊保持纯澈无溢色、细床海岸线清晰可见，同时国界线（深梅墨实线）与边疆界（赭褐虚线）贴合疆域边界，各国首都以红底鎏金五角星标识。
4. 点击 **`文化`** 芯片或打开 **`叠加`** 弹层的「人文与文明（M4）」分组切换 `政权疆域 / 文化圈 / 自然地理州`，观察无人荒野（极地、大漠、严寒高地）自然留白、无聚落散布。
5. 打开 **`要素`** 弹层，独立开关 `国界线（国际·边疆）`、`聚落`、`道路`、`航线`，确认画布与左下角浮动图例（`国界线`、`边疆界`、`国都`）同步显隐。
6. 切换 **2D 地图** 与 **3D 球体** 视图，缩放检查国界线经中央经线无拉丝穿屏，点击任意陆地格、国都星标与跨境道路，确认右侧检查器与悬停卡片同源显示自然州、文化生态原型、所属政权与道路政治属性。
7. 在左侧参数面板将「人文生成模式」切换为 **`纯地理（M2/M3）`** 并观察自动重建：国界线、政权/文化芯片与国都星标退出，聚落与路网恢复纯地理 M2/M3a 分布；再切回 `文明政权（M4）` 确认可无损恢复。
