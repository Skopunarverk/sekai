# M3b 设计规格：矿藏-聚落与跨国资源贸易联动

- **日期**：2026-12-06
- **状态**：已实现并验证（Seed 42 Draft 实测通过，待用户 UI 终验）
- **上位约束**：`AGENTS.md`（极简哲学、DRY/SSOT、高内聚低耦合、功能模块正交、出处纪律、改变产物必须升版本、算法与 UI 同步交付）、[2026-12-03-human-geography-roadmap.md](./2026-12-03-human-geography-roadmap.md) §2.3、[2026-12-03-mineral-deposits-design.md](./2026-12-03-mineral-deposits-design.md)。

---

## 1. 架构定位：平行正交的资源贸易层

自然层矿藏（`MineralLayerSnapshot`）是可在已发布世界上**实时交互编辑**的世界数据层（`2026-12-03-mineral-deposits-design.md` §2.1–2.2），与冻结地形/M1–M5 管线分离，以保证调整矿藏配额或切换预设时不令地形与地名失效。

遵循 `AGENTS.md` §4「新能力优先做成平行的正交单元」，M3b 定义为只读、纯确定性的平行快照 **`ResourceTradeSnapshot`**（`src/world/human/resource_trade.rs`）与生成器 **`ResourceTradeGenerator`**（`src/generators/human/resource_trade.rs`）：

- **输入**：`(AtlasTerrainSnapshot, HabitatSnapshot, CivilizationSnapshot, SettlementRouteSnapshot, MineralLayerSnapshot)`；
- **身份与版本**：`HUMAN_RESOURCE_TRADE_MODEL_VERSION = 1`；BLAKE3 指纹绑定五份上游指纹与模型版本；不修改既有 `AtlasTerrain`、`Habitat`、`Civilization`、`SettlementRoute`、`Toponymy` 产物与工程文件配方；
- **实时联动**：在 `TemplateApp::sync_mineral_layer()` 中与 `MineralLayerSnapshot` 同步刷新（典型耗时 `< 15 ms`），修改矿藏配置、增删矿种或切换写实/奇幻预设时，矿业支线、聚落特产与跨国战略商路即时重算并刷新 2D/3D 图层。

---

## 2. 数学模型与常量出处（SSOT 归口 `src/world/human/constants.rs`）

### 2.1 矿点归属与矿业支线（Von Thünen 1826 / Christaller 1933 腹地模型）
- **陆上矿点**：在 `HabitatSnapshot::land_edge_cost` 构成的静态陆路图上以全部聚落为多源做一次 Dijkstra（截断成本 `MINERAL_MINING_MAX_COST_KM = 650.0` km-eq），将每处启用的陆上矿点绑定至最低陆路代价可达聚落；当矿点格元不同于所属聚落格元时，沿前驱链重建唯一最短代价 **`MiningSpur`**（矿业支线）。
- **陆架近海矿点**：对位于浅海大陆架的启用矿点，匹配球面大圆距离 `<= MINERAL_OFFSHORE_MAX_DIST_KM = 420.0` km 内的最近海港/沿海聚落（不生成陆路支线）。
- **单矿点有效产出**：
  $$w_{\text{dep}} = g(\text{grade}) \cdot \text{size\_index} \cdot \exp(-c / L_{\text{mine}}) \cdot v(\text{category})$$
  其中 `MINERAL_MINING_DECAY_KM = 320.0` km-eq（适配 136 km Voronoi 格距的作者先验）；品位倍率 `Poor=0.55 / Moderate=1.0 / Rich=1.6 / Bonanza=2.5` 与自然层 `MineralGrade` 单调一致；类别战略贸易权重 `Metal=1.2 / Precious=1.6 / Energy=1.1 / Industrial=0.9 / Fantasy=1.8` 为声明作者先验。

### 2.2 政权资源控制归属
- 在 M4 `Civilization` 模式下，每处矿点继承其所在格元的权威政权 `civ.polity_at(dep.cell)`；汇总生成各政权的 `PolityResourceProfile`（境内矿点数、主产矿种、总输出/输入贸易流及前三大输出/输入矿种）。

### 2.3 多式联运分矿种引力贸易流（Wilson 1967 产出约束空间交互模型）
- **复用同一多式联运图**：直接复用 `SettlementRouteSnapshot` 的陆路、海运（`SeaMajor`/`SeaMinor`）与内河航道（`River`）拓扑，节点港口换乘代价复用 `PORT_TRANSFER_COST_KM`，跨国段沿用 `POLITY_BORDER_CROSSING_PENALTY` 关税/边境摩擦，避免任何双份路网。
- **稀缺度驱动需求**：对每个矿种 $m$，聚落 $j$ 的消费需求为
  $$D_j(m) = \text{size\_index}_j^{\alpha} \cdot \mu(\text{tier}_j, \text{capital}_j) \cdot \frac{1}{1 + S_j(m) / (0.25 \cdot \bar{S}_m + \varepsilon)}$$
  其中 $\alpha = \text{GRAVITY\_ALPHA}$，等级需求系数 `Capital=1.5 / Metropolis=1.35 / RegionalCenter=1.0 / Town=0.65`（大都市与国都对异地矿产具有更高集聚需求，而本地富产该矿种的聚落需求被自然抑制）。
- **严格产出守恒分配（Wilson 1967）**：对每个有产出且存在可达需求城市的产地 $i$，按距离衰减 $(C_{ij} + d_0)^{-\beta}$（复用 `GRAVITY_SOFTENING_KM`、`GRAVITY_BETA`）分配双边货流：
  $$F_{ij}(m) = S_i(m) \cdot \frac{D_j(m)(C_{ij} + d_0)^{-\beta}}{\sum_{k \neq i} D_k(m)(C_{ik} + d_0)^{-\beta}}$$
  确保 $\sum_{j \neq i} F_{ij}(m) = S_i(m)$（校验相对残差 $\le 10^{-5}$）。
- **Brandes 逆拓扑边流累加**：从每个产地单源最短路径树按逆拓扑序以 $O(|V|+|E|)$ 将各矿种货流累加至对应 `RouteSegmentId` 与过境节点（严格排除起终点本地收发），统计每条航路/干道的 `total_flow`、`cross_border_flow`、`dominant_species_index` 与 `is_strategic_corridor`（长度加权前 `STRATEGIC_TRADE_CORRIDOR_SHARE = 0.18` 的高流量贸易干线）。
- **战略咽喉节点**：筛选具备跨国或大宗过境货流的关隘镇（`is_pass_town`）与活跃枢纽港（`port_kind.is_port()`），按 `transit_flow` 排序发布。

---

## 3. UI 与呈现验收契约（算法与 UI 同步交付）

1. **2D/3D 地图叠加**：在「要素」菜单与矿藏子栏新增「资源商路（矿业支线·跨国贸易）」开关；启用时在 2D 投影（支持 `±π` 经线无缝剖分）与 3D 球面上绘制：
   - 矿业支线（细虚线连接离城矿点与所属矿镇）；
   - 战略资源商路（琥珀金/按聚焦矿种着色的双描边高对比走廊，跨国商路加注高亮）；
   - 咽喉贸易枢纽外环；
   - 支持与矿藏面板「聚焦单矿种 / 按类别筛选」自动联动。
2. **同源检视栏**：
   - 点击聚落：展示「主导特产」「矿业腹地（挂靠矿点数）」「资源贸易（输出 / 输入 / 过境流量与咽喉标识）」；
   - 点击政权格元：展示「境内矿产（矿点数与主产矿种）」与「政权贸易（净输出 / 主要进出口矿种）」；
   - 点击干道/航道：展示「资源货流（主导矿种、跨国占比、是否战略商路）」。
3. **每项承重技术的出处**：
   - Von Thünen (1826) *Der isolierte Staat* & Christaller (1933) *Die zentralen Orte in Süddeutschland*（矿点-城镇腹地归属与距离衰减）；
   - Wilson (1967), *Transportation Research* 1(3), 253–269（产出约束熵最大空间交互引力模型与严格流量守恒）；
   - Brandes (2001), *J. Math. Sociol.* 25(2), 163–177（逆拓扑序线性时间最短路径树边/点过境流累加）；
   - Scheidel (2014) ORBIS 多式联运换乘与陆/水运成本体系（复用 Sekai M3a `PORT_TRANSFER_COST_KM`）。

---

## 4. Seed 42 Draft 实测记录

由 `cargo test --release --test m3b_resource_trade -- --nocapture` 实测得到：

- 启用矿点：`254`，挂靠聚落：`113`，矿业支线：`80` 条；
- 总资源贸易流量：`1625`，其中跨国贸易流：`1176`（占比 `72.4%`）；
- 战略资源商路段：`97`，战略咽喉枢纽：`16`，境内产矿政权：`24`；
- 产出-流量守恒相对残差：`2.54e-15`（远低于 `RESOURCE_TRADE_CONSERVATION_REL_TOL = 1.0e-5`）；
- 单次实时生成耗时：`14.75 ms`（满足实时联动编辑矿藏配额与预设切换的交互目标）。
