# Sekai 人文地理层 M6 设计规格：按需局部地形适配城图（Local Terrain-Adaptive City Plan）

日期：2026-12-05（R1 顶层架构重构：统一拓扑街区剖分 + OBB 紧凑地块切分）  
状态：R1 实施规格（取代初版“沿街撒矩形 + 独立流线/城墙”方案）  
分支：`research/cities-and-roads`  
前置文档：
- [AGENTS.md](../../../AGENTS.md)（极简哲学、唯一事实源、出处纪律、单层真值 T、算法与 UI 同步交付）
- [2026-11-03-world-truth-scope-design.md](./2026-11-03-world-truth-scope-design.md)（§3.3 按需区域嵌套精化边界）
- [2026-12-02-cities-and-roads-m1-m2-design.md](./2026-12-02-cities-and-roads-m1-m2-design.md)（M1+M2 聚落与陆路骨架）
- [2026-12-03-m3a-water-transport-design.md](./2026-12-03-m3a-water-transport-design.md)（M3a 水运、港口与通航内河）
- [2026-12-03-m4-civilization-design.md](./2026-12-03-m4-civilization-design.md)（M4 文化原型与主权政权）
- [2026-12-04-m5-toponymy-design.md](./2026-12-04-m5-toponymy-design.md)（M5 双语地名）

---

## 1. 目标、架构边界与零侵入承诺

本里程碑为 Sekai 增加**按需局部地形适配城图（M6）**：玩家在全球地图点击任意聚落后，可在检视栏一键打开内嵌 2D 交互城图视窗，即时查看由该聚落**真实真值层 T 边界条件**驱动生成的局部地形、河流/海湾、入境主干道与石桥、地形自适应城墙/护岸、张量场街网、地标与建筑轮廓。

### 1.1 严守单层真值 T 与零侵入原则
1. **不改变任何全球已发布产物**：`AtlasTerrainSnapshot`、`HabitatSnapshot`、`CivilizationSnapshot`、`SettlementRouteSnapshot`、`ToponymySnapshot` 及其模型版本、指纹、工程文件格式（`PROJECT_FORMAT_VERSION`）**全部零改动**。
2. **零冷启动耗时增量**：全球世界生成管线不运行 M6；仅在用户主动点开某座聚落的城图时按需计算，并在 UI 会话中按 `(world_fingerprint, SettlementId)` 缓存当前结果。
3. **显式尺度诚实声明**：遵守 `AGENTS.md`（2026-11-03 修订）与 `2026-11-03-world-truth-scope-design.md` §3.2–§3.3——局部城图视窗明确标注「按需局部推演（以真值层 T 岸线/水文/路网/高程为边界条件，城内街巷与微地形为次网格派生细节，不构成全球真值）」。
4. **模块正交分层**：
   - `src/world/human/city_plan.rs`：纯领域契约、物理/几何常量、因果标签枚举、栅格点读数助手；
   - `src/generators/human/city_plan.rs`：从真值层 T 快照提取真实边界条件 + 五阶段地形适配城图生成器；
   - `src/view/palette.rs`：城图制图色板唯一事实源（SSOT）；
   - `src/ui/city_plan.rs`：独立正交的 `egui` 城图视窗（平移/缩放、图层开关、实时悬停高程/坡度/分区读数）；
   - `src/ui/spherical.rs` & `src/app.rs`：在聚落检视栏挂载「查看局部城图」入口与单槽缓存。
5. **零新增第三方依赖**：完全复用既有 `blake3`、`rand_chacha`、`noise`、`egui`、`serde`、`thiserror`，桌面端与 `wasm32-unknown-unknown` 构建一致兼容。

---

## 2. 真值层 T 边界条件提取（`CityBoundaryConditions`）

给定已发布的 `(AtlasTerrainSnapshot, HabitatSnapshot, CivilizationSnapshot, SettlementRouteSnapshot, ToponymySnapshot)` 与 `SettlementId`：

### 2.1 局部切平面坐标系
- 锚点 $\mathbf{p}_0 \in S^2$ 取 `PreparedHumanGlobeGeometry` 的干陆呈现锚点（若无则回退至聚落所在格元质心 `cell.centroid`）。
- 构造右手局部东-北切平面基 $(\hat{\mathbf{e}}, \hat{\mathbf{n}})$：
  $$\hat{\mathbf{e}} = \operatorname{normalize}(\hat{\mathbf{z}} \times \mathbf{p}_0), \qquad \hat{\mathbf{n}} = \mathbf{p}_0 \times \hat{\mathbf{e}}$$
  （极点退化时改用 $\hat{\mathbf{x}} \times \mathbf{p}_0$）。
- 局部窗口尺寸由聚落等级 `SettlementTier` 确定（`Metropolis` 2400 m × 1680 m、`RegionalCenter` 2080 m × 1456 m、`Town` 1760 m × 1232 m），统一离散为 `160 × 112` 规则网格（格距 `11–15 m`）。

### 2.2 五类真实边界条件
1. **连续细床基底**：在局部切平面按 `EARTH_WATER_REFERENCE_RADIUS_M` 球面映射采样 `AtlasTerrainSnapshot::sample_surface_batch`，获取真实基准高程 $B(\mathbf{q})$、宏观坡度向量 $(\partial_E B, \partial_N B)$ 与连续水陆归属（`DryLand` / `Ocean` / `Lake`）。
2. **邻海/湖海岸方位与良港几何**：统计聚落格元 1-ring 邻接海洋/湖泊格的局部切平面质心方向，得出真实海岸方位角 $\theta_{\text{sea}}$、是否天然良港（`is_natural_harbor`，三面环陆避风湾）及不冻通航属性（`port_kind.has_sea()`）。当 `sample_surface_batch` 窗口内尚未落入细床海岸零等值线、但真值层 T 已判定该城为海港/滨海时，沿真实 $\theta_{\text{sea}}$ 在窗口边缘按连续岸线函数引入对应海湾/港岸，保证真值层 T 的港口身份与局部城图一致。
3. **真实河道拓扑与宽度**：检索 `AtlasTerrainSnapshot::rivers()` 中流经或邻接 `settlement.cell` 的最大流量河段，提取上游入境方位 $\theta_{\text{in}}$、下游出境方位 $\theta_{\text{out}}$、年均流量 `mean_discharge_m3_s` 与 Leopold–Maddock 满岸河宽 `width_m`（限幅至城图可见物理尺度 `16–84 m`）。
4. **真实入境道路方位与等级**：遍历 `SettlementRouteSnapshot::routes_at_cell(settlement.cell)`，对每条陆路 `RouteSegment` 取相邻格元在局部切平面上的真实方位角、道路等级（`Trunk` / `Regional` / `Local`）与是否跨国界（`crosses_border`），去重后作为城图边界上的主干道入口点。
5. **因果城市特征标签（借鉴 Azgaar 分类，改由 Sekai 因果驱动）**：
   - `Capital`：`settlement.is_capital`
   - `Citadel`：`is_capital || is_pass_town || touches_border_route || (tier == Metropolis && culture != Nomadic)`
   - `Walled`：`culture != Nomadic && (is_capital || is_pass_town || touches_border_route || tier != Town || size_index >= 1.15)`
   - `Plaza`：`tier != Town || traffic_centrality > 0.0 || land_connectivity >= 2`
   - `SeaPort` / `RiverPort` / `NaturalHarbor`：直接映射 `port_kind` 与 `is_natural_harbor`
   - `PassFortress`：`is_pass_town`
   - `BorderBastion`：关联路段含 `crosses_border` 或 1-ring 存在异国政权格元
   - `Temple`：`is_capital || is_culture_hearth || tier == Metropolis`
   - `Shantytown`：`Walled && (tier == Metropolis || (port_kind.is_port() && size_index >= 1.25))`

---

## 3. R1 统一顶层架构：单平面拓扑街区剖分（Unified Ward-Partition Pipeline）

初版采用“星形 A\* 干道 + 独立等时线城墙 + 独立张量流线 + 栅格撒离散矩形”四套互不知晓的几何机制，导致所有城市趋向圆形辐射状且建筑离散留白大。**R1 从顶层设计彻底倒置为单一平面拓扑复形**：

1. **因果城市形态原型（`CityMorphology`）**：由真值层 T 地形、港口属性、文化原型（`CultureArchetype`）与政权等级共同唯一决定，不再千城一面：
   - `PlannedGrid`（方格礼制城）：`Agrarian` 农耕文化或大政权首都——正交轴线街区格网 + L1 偏置礼制城廓，遇河海/陡崖自然退让；
   - `WaterfrontSpine`（滨水带状港城）：海港或大河港（`Maritime` / `Riverine` / `Lacustrine`）——按水体距离分层沿岸线排布滨水街区，形成多层平行岸线街道与垂直码头短巷；
   - `PassRibbon`（关隘带状要塞）：`is_pass_town` 或 `Highland` 山地城——沿穿关干道与等高线延展的双门带状要塞；
   - `OrganicMarket`（有机多核商镇）：丘陵/林地/自然发育商镇——泊松撒点 + Lloyd 松弛形成紧凑不规则多边形中世纪街区；
   - `NomadicCamp`（游牧营盘）：`Nomadic` 游牧文化——无墙同心/月牙帐幕群。
2. **精确半平面裁切 Voronoi 街区剖分（Sutherland–Hodgman Exact Voronoi）**：
   - 按 `CityMorphology` 在局部窗口内布设 `90–160` 个街区种子，用精确垂直平分半平面裁切构造严格凸多边形街区复形，消除所有悬挂断头路与拓扑错位。
3. **单一拓扑图派生城墙、干道、石桥、城门与地标**：
   - 在街区邻接图上跑各向异性生长距离 $\Phi$ 选出内城街区集合；
   - **城墙 = 内城街区集合的精确拓扑外边界边**：邻接水域边自动成为石砌护岸/码头驳岸，邻接陆地/崖壁边成为厚石城墙与角楼，零错位、零压房；
   - **主干道与石桥 = 在同一街区边图上跑地形代价 A\***：从真值层 T 真实入境方位连通至广场/要塞街区，穿墙节点即为城门楼，跨河边段即为石桥；
   - **地标 = 独立街区**：中心集市广场（开阔铺装，周边商铺紧贴广场边界围合）、高地要塞（制高点街区）、圣殿（礼制街区）。
4. **街区向内缩进 + Vanegas (2012) OBB 递归地块切分**：
   - 每个住宅/商业/港区街区按各边道路等级向内精确半平面缩进路幅（主干道/城墙 `5.0 m`、内街 `2.8 m`、驳岸 `3.6 m`）；
   - 以精确最小面积外接矩形（OBB）沿最长轴递归二分切分至真实建筑地块面积（`140–340 m²`），丢弃不临街的纯内腹细片（自然涌现古城内院/天井），再内缩 `0.7–1.1 m` 屋檐窄缝，直接产出紧实咬合的**多边形建筑基底与屋脊线**；
   - 所有建筑顶点严格满足干陆且坡度 $\le 20.5^\circ$；城外缓坡街区（$\le 13^\circ$）保留为沿等高线犁纹的多边形农田。

---

## 4. 验收标准与测试范围

1. **单元测试（纯合成边界条件）**：
   - 同输入确定性：相同 `CityBoundaryConditions` 两次生成结果逐字段一致；
   - 物理/几何硬不变式：所有建筑四角均在干陆、坡度 $\le 20.5^\circ$、全部坐标有限且在窗口内；
   - 文化/标签因果分化：游牧聚落无城墙，关隘/首都具备要塞与城墙，海港生成码头，河城跨河干道生成石桥。
2. **真实世界集成测试**：
   - 在已发布 Civ Atlas 世界（seed 42 Draft）上选取真实海港、内陆大都市/首都与普通城镇，走完整 `extract_city_boundary_conditions → generate_local_city_plan` 流程并校验所有不变式与耗时。
3. **UI 同步交付与用户验收**：
   - 桌面端选中任意聚落 → 检视栏显示因果标签与「查看局部城图」按钮 → 弹出交互式 2D 城图视窗（支持拖拽平移、滚轮缩放、重置视图、5 个图层开关、鼠标悬停实时高程/坡度/分区读数）；
   - 验证 `cargo test` 目标套件与 `cargo check` 通过。

---

## 5. 每项承重技术的出处

| 技术 / 常量 | 出处 | 在本规格中的用途 |
|---|---|---|
| 地形与水岸引导的张量场街网 | Chen, G., Esch, G., Wonka, P., Müller, P., & Zhang, E. (2008). *Interactive Procedural Street Modeling*. ACM TOG (SIGGRAPH 2008), 27(3), Article 103. | 4-重交叉场融合等高线切向、水岸切向与核心轴向，驱动 RK2 街巷流线追踪 |
| 道路骨架与土地利用分层 | Parish, Y. I. H., & Müller, P. (2001). *Procedural Modeling of Cities*. Proc. SIGGRAPH 2001, 301–308. | 主干道优先骨架 + 次级街巷吸附 + 地块沿街填充的分层架构 |
| 建筑可建最大坡度阈值（`20.5°`） | Vanegas, C. A., Kelly, T., Weber, B., Halatsch, J., Aliaga, D. G., & Müller, P. (2012). *Procedural Generation of Parcels in Urban Modeling*. CGF 31(2), 681–690；常规山地城建坡度上限（约 35%–38% 坡比 $\approx 19.3^\circ\text{–}20.8^\circ$）。 | 陡坡禁建裁切、道路高坡惩罚与梯田农垦上限 |
| 满岸河宽水力几何 | Leopold, L. B., & Maddock, T. (1953). *The Hydraulic Geometry of Stream Channels and Some Physiographic Implications*. USGS Professional Paper 252. | 复用 `AtlasRiverSegment::width_m` 作为城内河槽宽度基准 |
| 城墙等值线提取 | Lorensen, W. E., & Cline, H. E. (1987). *Marching Cubes*（2D 退化即 Marching Squares）. SIGGRAPH 1987. | 从地形加权 Dijkstra 等时线提取自动贴合崖脚与水岸的连续城墙折线 |
| 最优地形干道寻路 | Hart, P. E., Nilsson, N. J., & Raphael, B. (1968). *A Formal Basis for the Heuristic Determination of Minimum Cost Paths* (A\*). IEEE TSSC 4(2). | 从真值层 T 入境道路方位寻优穿谷、避陡坡、择窄河架桥的主干道 |
| 聚落功能特征分类词表 | Azgaar's Fantasy Map Generator (`Azgaar/Fantasy-Map-Generator` @ `d28e477`, `burgs-generator.ts`). | 借鉴首都/要塞/城墙/广场/港口/神庙/外郭标签词表，但由 Sekai 物理与 M4 文明因果替代随机掷骰 |
| 按需区域嵌套边界契约 | Sekai 既有规格 `docs/superpowers/specs/2026-11-03-world-truth-scope-design.md` §3.3。 | 确立“全球真值保持单层 T、局部城图按需派生并标明次网格细节”的架构边界 |
| 共享顶点街区拓扑与原地平滑 | Oleg Dolya (Watabou), *TownGeneratorOS* (`Model.hx`, `CurtainWall.hx`, `Topology.hx`, `Polygon.hx`). | 螺旋 Voronoi 撒种（Vogel–Watabou 混合半径）、仅中心 4 格选择性 Lloyd 松弛、`optimizeJunctions` 短边合并、共享顶点池上的城墙与主干道原地平滑（使相邻街区随曲线大道无缝贴合）、城门外侧街区劈分 |
| 街区分型、内巷切分与复合建筑融合 | Oleg Dolya (Watabou), *TownGeneratorOS* (`wards/Ward.hx`, `wards/CommonWard.hx`, `wards/Castle.hx`, `wards/Cathedral.hx`, `wards/Market.hx`, `wards/Park.hx`, `wards/Farm.hx`, `building/Cutter.hx`, `mapping/CityMap.hx`, `mapping/Palette.hx`). | 11 类城内/郊区功能街区（广场、堡垒、圣殿、园林、官署、兵营、贵族、商肆、工坊、民坊、港区、外郭、农庄）；`createAlleys` 最长边分级切分（大块微倾、单屋正交、内巷/屋檐双级间距、对数正态面积离散、`emptyProb` 自然内院）；`createOrthoBuilding` 多翼复合轮廓 + 双遍描边填充融合；`filterOutskirts` 沿城门与公路自然衰减；城内道路负空间呈现与节制古旧纸图配色 |

---

## 6. 修订记录

### 修订 R3（2026-12-05）：Watabou 共享顶点拓扑引擎与负空间制图重构

- **动机**：R1/R2 暴露了三大顶层缺陷：（1）窗口 `2.4 km` 过大导致城体仅占视口 ~22%；（2）城墙与主干道各自独立平滑，与街区多边形脱节且内街折线生硬；（3）所有街区使用单一匀质红色矩形切割，缺乏 Watabou 的街区节奏、内巷层级、园林绿地、复合建筑轮廓、沿路渐变外郭与负空间道路清晰度。
- **架构演进（`src/generators/human/city_plan_layout.rs` + `src/ui/city_plan.rs` + `src/view/palette.rs`）**：
  1. **英雄比例取景**：窗口尺度收束为大都会 `1,240 m`、区域中心 `980 m`、城镇 `840 m`，城体自然占据约 50%–62% 视口；
  2. **单一可变共享顶点池（`SharedWardComplex`）**：Vogel–Watabou 混合螺旋撒种（方格礼制城核心保留正交格网）+ 仅中心 4 格 Lloyd 松弛 + `optimizeJunctions` 短边焊合 + 城墙与主干道**原地修改共享顶点**，令街区边缘与弯曲大道/城墙严丝合缝；
  3. **多类型街区与 Watabou 几何算子**：完整移植 `createAlleys`、`createOrthoBuilding`（驱动城堡主楼、十字圣殿、贵族庄园与乡村农庄）、`Park` 放射花坛树冠、`Market` 偏心集市厅、`filterOutskirts` 沿路渐变外郭，以及跨河石桥与对岸桥头外郭；
  4. **负空间街巷与双遍轮廓融合**：城内街道由街区逐边内缩留白呈现（不再用粗深棕线压盖房屋），复合建筑以“先统一粗描边、再无边填充”无缝融合 L/U/T 形多翼轮廓，同时保留 Sekai 真实山影、等高线、海岸涟漪与 `<= 20.5°` 坡度禁建硬契约。
- **实测（Seed 42 Draft Release）**：4 座不同地貌聚落单城耗时 **9.7–16.4 ms**，全部通过干陆与坡度校验，且原生与 `wasm32-unknown-unknown` 双目标 0 警告编译通过。

### 修订 R4–R5（2026-12-05）：拓扑切角弧形城墙与零缝共墙历史密度

- **改进项（[city_plan_layout.rs](file:///D:/hemifuture/sekai-cities-roads/src/generators/human/city_plan_layout.rs)、[src/ui/city_plan.rs](file:///D:/hemifuture/sekai-cities-roads/src/ui/city_plan.rs)、[src/view/palette.rs](file:///D:/hemifuture/sekai-cities-roads/src/view/palette.rs)）**：
  1. **防御凹袋吸收 + 共享顶点池 Chaikin 弧化切角**：放开城墙平滑对外郊街区的温和内凹限制，并对转角 `> 22°` 的陆地凸出墙角执行 2 遍拓扑切角（同步更新墙内外共享顶点），消除尖角折线并使墙内建筑无缝贴合弧形城墙；
  2. **零缝共墙联排与历史覆地率**：`HOUSE_EAVES_GAP_M` 收至 `0.0 m`（严格对齐 Watabou `Ward.createAlleys` 共墙切分），收紧城内路幅（主干道 `4.9 m`、内街 `2.3 m`、城墙内马道 `2.35 m`、内巷 `1.05 m`），街区内部空地率回归 `2%–6%`（仅保留自然小天井），角屋紧致度放宽至 `>= 0.20` 以填满弧墙边角；
  3. **贴墙外郭、等高线排线农田与八向指北花**：`Shantytown` 外郭沿外城墙与官道连片延展，乡村田块改用精确多边形裁剪的等高线排线犁纹，地图视窗补齐八向复古指北花。
- **实测（Seed 42 Draft Release）**：4 座聚落建筑数提升至 **920–1,625 栋**，单城耗时 **13.2–19.4 ms**，原生与 `wasm32-unknown-unknown` 均 0 警告编译通过。

### 修订 R6（2026-12-05）：非均匀撒种、同心内环平滑与两阶段斜巷细长街区切分

- **动机**：R5 仍有两点机械感：（1）Vogel 黄金角向日葵撒种与方格城等距网格产生过于方正齐整的块体；（2）粗 Voronoi 街区直接按正交最长边递归，在每个块体内部生成迷你棋盘格。
- **改进项（[city_plan_layout.rs](file:///D:/hemifuture/sekai-cities-roads/src/generators/human/city_plan_layout.rs)）**：
  1. **非均匀有机撒种**：有机/港口/关隘城改回 Watabou 高扰动不均匀螺旋（允许块体面积与长宽比自然分化），方格礼制城采用错落不等宽的礼制轴向块距并向外缘自然过渡；
  2. **内环街道原地平滑**：除城门至广场主干道外，对距城墙一街区深度的同心内环共享顶点同步执行原地拉顺；
  3. **两阶段历史切分**：阶段 A（`carve_organic_subblocks`）先沿弧形城墙内侧切出 `17.5–23.5 m` 同心弧带，再用带 `±14°–35°` 倾角的中世纪曲巷将大块破成细长不规则梯形/熨斗形次街区；阶段 B（`slice_strip_to_rowhouses`）仅对 2 屋进深的细长条带做脊线对分与沿街切屋，彻底消除块内棋盘格。
- **实测（Seed 42 Draft Release）**：4 座聚落 **903–2,047 栋**，单城耗时 **17.9–25.0 ms**，原生与 `wasm32-unknown-unknown` 均 0 警告编译通过。
