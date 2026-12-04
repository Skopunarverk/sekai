# Sekai 人文地理层 M3a 设计规格：海运航线、通航内河与多式联运引力网络

日期：2026-12-03  
状态：已定稿并进入实施（M3a：水运闭环；M3b 矿产联动待后续独立解耦接入）  
分支：`research/cities-and-roads`  
前置文档：
- [AGENTS.md](../../../AGENTS.md)
- [2026-11-03-world-truth-scope-design.md](./2026-11-03-world-truth-scope-design.md)（单层真值 T + 纯呈现 LOD）
- [2026-12-02-cities-and-roads-research.md](./2026-12-02-cities-and-roads-research.md)（Azgaar & Civ Atlas 源码剖析）
- [2026-12-02-cities-and-roads-m1-m2-design.md](./2026-12-02-cities-and-roads-m1-m2-design.md)（M1+M2 已冻结规格）
- [2026-12-03-m3a-water-transport-baseline.md](../measurements/2026-12-03-m3a-water-transport-baseline.md)（种子 `42`、`27276201` M3a 基线实测）

---

## 1. 目标、边界与版本策略

本规格定义 Sekai 人文地理层 **M3a（海运航线 + 通航内河／湖泊航道 + 多式联运引力流 + 双视图 UI 同步交付）** 的权威契约、算法、渲染与验证标准。

### 1.1 范围与显式边界
- **零侵入自然管线与 M1 底座**：不修改 `AtlasTerrainSnapshot` 与 `HabitatSnapshot` 的生成算法或结构，`HUMAN_HABITAT_MODEL_VERSION` 维持 `1`。全部水运物理输入（`land_ocean`、`monthly_sea_surface_temperature_c`、`monthly_air_temperature_c`、`rivers`、`lakes`、`cell_lake_id`）均只读消费已发布 `AtlasTerrainSnapshot` 与既有 SSOT 常量。
- **阶段版本提升（遵守 `AGENTS.md` 改变产物必须升版本）**：`HUMAN_SETTLEMENT_ROUTES_MODEL_VERSION` 从 `1` 升至 **`2`**。`current_generator_identity()` 自动将旧 CivAtlas 配方标记为 `UpgradeRequired`，非 CivAtlas 配方保持 `Exact`。
- **单层真值 T 承诺**：海运航线与内河／湖泊航道拓扑仅定义在真值层 T（~34k Voronoi 网格）上，代表宏观水运走廊；小于真值格距的窄海峡、小型内河支流与港口泊位属于未解析细节。
- **M3b 矿产联动边界**：本规格聚焦 M3a 纯水运闭环，不将实时可编辑的 `AtlasMineralsArtifact` 耦合进 `SettlementRouteStage` 地形构建链，以保持矿藏两级配方架构的清爽解耦。
- **性能增量目标**：M3a 水运构网 + 多式联运引力流增量目标 **`<= 40 ms`**，M1+M2+M3a 纯计算总耗时目标 **`<= 100 ms`**（单线程 Release）。

---

## 2. 数据契约与校验不变式（`src/world/human/`）

### 2.1 新增与扩展类型
1. **`PortKind`**（`#[repr(u8)]`，入二进制 BLAKE3 指纹）：
   - `None = 0`：内陆非港口聚落；
   - `Sea = 1`：活跃海港（接入海运航线，或不冻海岸聚落）；
   - `River = 2`：活跃内河／湖港（接入通航内河或湖泊航道）；
   - `SeaAndRiver = 3`：河海联运枢纽港（同时接入海运与内河／湖泊航道）。
2. **`RouteTier`**（`#[repr(u8)]`，与既有陆路三档正交扩展）：
   - 陆路（`is_land() == true`）：`Trunk = 0`、`Regional = 1`、`Local = 2`；
   - 水运（`is_water() == true`）：
     - `SeaMajor = 3`：主要远洋／跨陆主干海运航线（全局可见，高引力流或主大陆间海运骨架）；
     - `SeaMinor = 4`：次级近岸／岛屿支线海运航线（缩放渐显，与 `Local` 道路共享同一清晰度分层原则）；
     - `River = 5`：通航内河与不冻湖泊航道。
3. **`Settlement`** 新增正交字段（全部纳入 BLAKE3 指纹）：
   - `pub port_kind: PortKind`；
   - `pub water_connectivity: u16`（入射水运压缩路段数；`connectivity` 保持总入射路段数 `land + water`）。
4. **`RouteSegment`** 复用同一结构体表示陆路与水运压缩路段：
   - `length_km`：物理球面大圆里程（km）；
   - `travel_cost_km`：终态静态**陆路等效旅行代价**（km eq；水运边已乘 ORBIS 运价倍率，从而与陆路在同一量纲下参与多式联运 Brandes 引力流）；
   - `gravity_flow`：统一多式联运 Brandes 客货流量。

### 2.2 `validate()` 与 `validate_against()` 严格物理不变式
1. **分模式边唯一性**：
   - 陆路集合内（`Trunk | Regional | Local`）任意规范 `EdgeId` 至多出现一次；
   - 水运集合内（`SeaMajor | SeaMinor | River`）任意规范 `EdgeId` 至多出现一次；
   - 允许陆路与内河航道在 136 km 河谷宏观尺度上共用同一 `EdgeId`（呈现层已通过 `RIVER_ROAD_OFFSET_RAD` 错开绘制）。
2. **严禁海运陆上抄近道（杜绝伪运河）**：
   - 任意 `SeaMajor | SeaMinor` 路段的所有**内部格元** `cells[1..len-1]` 必须全部为不冻海洋格（`LandOceanKind::Ocean && ocean_cell_is_ice_free`）；
   - 陆地格仅允许作为海运路段的端点（海港或河海交汇入海口），严禁作为海运中间途经格。
3. **严禁内河跨分水岭跳河**：
   - 任意 `River` 路段的每一条边 `(u, v)` 必须**严格满足以下之一**：
     - 存在满足通航门槛的 `AtlasRiverSegment` 连接 `(u, v)`（`Q >= MAJOR_RIVER_DISCHARGE_M3_S`、纵坡 `<= NAVIGABLE_RIVER_MAX_SLOPE_M_PER_KM`、上游格 `MAT > LAKE_UNFROZEN_MIN_MAT_C`）；
     - 或 `u`、`v` 同时归属或邻接同一座不冻 `AtlasLake`（湖运航段）。

---

## 3. M3a 物理与图论算法（`src/generators/human/water_routing.rs`）

所有常量集中定义于 `src/world/human/constants.rs`（SSOT）。

### 3.1 通航内河与不冻湖泊网络
1. **通航河段判据（复用 M1 既有 SSOT 常量，见基线 §2）**：
   - `reach.mean_discharge_m3_s >= MAJOR_RIVER_DISCHARGE_M3_S (1,500.0 m³/s)`；
   - 河段纵坡 `|z_from.max(0) - z_to.max(0)| / L_km <= NAVIGABLE_RIVER_MAX_SLOPE_M_PER_KM (3.0 m/km)`（与 `ALLUVIAL_MAX_MEAN_SLOPE_M_PER_KM` 相同物理阈值，筛除山地急流峡谷）；
   - 上游格年均温 `MAT(from) > LAKE_UNFROZEN_MIN_MAT_C (-2.0 °C)`；若下游为海洋格，须满足 `ocean_cell_is_ice_free`。
   - **静态内河陆路等效运价**（ORBIS, Scheidel 2014：顺逆流对称均价约为平地陆运 `0.38×`）：
     $$C_{\text{river}}(e) = L_e \cdot \text{ORBIS\_RIVER\_COST\_RATIO}\quad (0.38)$$
2. **不冻湖泊航运（Azgaar 开敞湖提升 + 闭湖独立网）**：
   - 对每座 `AtlasLake`，收集其所有湖格（`cell_lake_id == Some(lid)`）及不冻湖岸格（`MAT > -2.0 °C`）。在湖格内部边以及湖岸聚落到相邻湖格的边上开放湖运边（同采 `ORBIS_RIVER_COST_RATIO = 0.38`）。
   - 开敞湖因上游入湖河与下游出湖河接入同一湖泊连通分量，自然与入海通航大河无缝联通；闭湖自动形成独立的内陆湖运子网。
3. **最小生成水系提取与河海入海口锚定**：
   - 标记所有位于通航河格或邻接不冻湖的聚落为**内河／湖港候选**；
   - 标记所有下游直接汇入不冻海的通航河口陆地格 `u_E`（若无聚落且上游连通至少 1 座通航河港，则记为**河海交汇入海口**）；
   - 在每个通航内河／湖泊连通分量上，以所有候选河／湖港（与河海交汇入海口）为终端构建精确最小 Steiner 森林（在河道树上即终端间唯一路径并集，含多格湖时用最短路树覆盖并做队列剥叶），严格避免绘制未连接任何聚落或海运的闲置河道分支。

### 3.2 球面海洋航线网络（Civ Atlas 离岸环距 + Urquhart + Spanner + 海陆竞争 + 复用收敛 A\*）
1. **不冻海离岸环距与静态海洋运价（基线 §1 & §3）**：
   - 在全部 `ocean_cell_is_ice_free` 格上做多源 BFS 算离岸步数 `sea_ring >= 1`（相邻陆地格为 `1`）；
   - 环距系数 `SEA_RING_MULTIPLIERS = [1.0, 1.0, 1.4, 2.0, 3.0]`（Civ Atlas `SEA_DEPTH`，`ring >= 5` 取 `3.0`）；
   - 海洋边 `(u, v)` 的原始航海阻力 `raw_sea_cost(e) = L_e * 0.5 * (m(ring_u) + m(ring_v))`（用于海运 Urquhart 与海陆竞争），其终态**陆路等效运价**（ORBIS, Scheidel 2014：海运 ≈ 平地陆运 `1/4–1/5`）为：
     $$C_{\text{sea}}(e) = \text{raw\_sea\_cost}(e) \cdot \text{ORBIS\_SEA\_COST\_RATIO}\quad (0.25)$$
2. **海港入海规则（杜绝跨半岛抄近道）**：
   - 候选海港 = 所有邻接至少 1 个不冻海格的聚落 $\cup$ 上述有上游河港的未建城通航入海口 `u_E`；
   - 海港可从自身任意相邻不冻海格 `haven` 出入海面（入海步代价 `L(port, haven) * 1.0`），但**海洋多源 Voronoi 与海洋 A\* 严格禁止经任何非起终点陆地格中转**。
3. **邻港图 → 规范 Urquhart → Althöfer 1.6-Spanner（复用 `routing.rs` SSOT）**：
   - 在不冻海面上跑多源 `raw_sea_cost` Voronoi 得邻港图；
   - 直接调用 `routing::prune_canonical_urquhart` 与 `routing::greedy_spanner(..., SPANNER_DETOUR_FACTOR)` 得到稀疏保连通候选港对 `(p_a, p_b)`。
4. **航程上限与同陆块海陆竞争（Civ Atlas `SEA_VS_LAND = 2.5`，基线 §3）**：
   - 丢弃 `raw_sea_cost > SEA_MAX_RAW_COST_KM (9,000.0)` 的极端无岛远洋超程航段；
   - 若 `p_a` 与 `p_b` 位于**不同陆块**（或任一端为跨海隔离点）：保留（连接大洲与群岛）；
   - 若 `p_a` 与 `p_b` 位于**同一陆块**：在静态 `land_edge_cost` 上跑截断上限为 `SEA_VS_LAND_COST_RATIO (2.5) * raw_sea_cost` 的纯地形陆路最短路；**仅当陆路静态代价 `> 2.5 * raw_sea_cost` 时开海运航线**（平直海岸走陆路，深海湾、半岛与山脉阻隔海岸走海运）。
5. **可采纳球面海洋 A\*（`0.5×` 航道复用收敛）**：
   - 按 `raw_sea_cost` 升序对通过筛选的港对执行规范方向 `(min_cell, max_cell)` 可采纳球面海洋 A\*（已有航道边 `ROUTE_REUSE_MULTIPLIER = 0.5`，严格仅扩展 `nav_ocean` 内部格），使邻近港口自动汇入离岸主航道，杜绝近海多线并排发散。
   - **死端剥叶与压缩提取**：海运建完后，若某未建城河口 `u_E` 未连上任何海运航线，则从水运图剥除其无用河尾；随后以「所有涉水聚落 $\cup$ 水运度 `!= 2` 岔口 $\cup$ 河海交汇口」为锚点，分别压缩提取 `Sea` 与 `River` 路段（保持 `Sea` 与 `River` 类型纯粹不混段）。

### 3.3 统一多式联运 Brandes 引力流与分级（`gravity.rs`）
1. **双层多式联运图（ORBIS 港口换装模型，Scheidel 2014）**：
   - 陆路锚点图（由陆路压缩路段构成）与水运锚点图（由 `Sea` + `River` 压缩路段构成）在每个同时接入陆路与水运的聚落（或纯水运单城孤岛的聚落）处通过一条**港口换装边 `(city_land <-> city_water)`** 耦合，换装静态代价为 `PORT_TRANSFER_COST_KM = 250.0 km eq`（约 2 格平地陆运里程，自然防止短距平直海岸误跳水运，同时让跨海与长距干线顺畅转运）。
   - 所有城市起讫需求均落于城市主节点 `city_land`（单城孤岛无陆路时该节点直连其港口换装边至 `city_water`）。
2. **全网可达对 Brandes 逆序累积与精确能量守恒**：
   - 不再局限于 `city_component[j] == city_component[s]`，而是覆盖**全部多式联运可达的无序城对 `(i < j)`**（真正把群岛与跨洋大洲纳入全球引力交换！）；
   - 严格检验多式联运能量恒等式至 `GRAVITY_CONSERVATION_REL_TOL = 1e-6`：
     $$\left|\sum_{e \in \text{land}} f_e c_e + \sum_{e \in \text{water}} f_e c_e + \sum_{p \in \text{ports}} f_p C_{\text{transfer}} - \sum_{(i,j)\in\mathcal{R}} F_{ij} C_{ij}\right| \le 10^{-6} \sum_{(i,j)\in\mathcal{R}} F_{ij} C_{ij}$$
   - 港口换装流量同样计入过境中心性（不包含本城起讫需求，严格保持既有无自环口径），使河口大港与跨海枢纽的 `size_index` 自然跃升。
3. **陆路与海运分级（单向无环，不回改拓扑）**：
   - **陆路**：沿用既有固定枢纽骨架 + 分陆块长度加权分位 + 队列剥叶（因多式联运引力流导入，通往海港与河口枢纽的腹地道路自然获得更高流量并晋级）；
   - **海运**：按全网海运路段引力流降序累计里程，前 `SEA_MAJOR_FLOW_LENGTH_SHARE (45%)` 里程（且 `flow > 0`）或连通两个主要大陆（`is_major_landmass`）的跨洋主段划为 `RouteTier::SeaMajor`，其余划为 `RouteTier::SeaMinor`；
   - **内河／湖泊**：统一标为 `RouteTier::River`；
   - **聚落连通度与规模反哺**：`SIZE_SEA_MAJOR_CONNECTIVITY_WEIGHT = 0.22`、`SIZE_SEA_MINOR_CONNECTIVITY_WEIGHT = 0.08`、`SIZE_RIVER_CONNECTIVITY_WEIGHT = 0.14`，单向计算 `size_index` 与三档聚落等级。

---

## 4. 纯呈现层、虚线着色器与 UI 同步交付

### 4.1 呈现几何（`src/view/human_overlay.rs`）
- **对称湿点锚定（海运防切半岛）**：
  - 陆路端点与聚落沿用既有干地锚点 `resolve_dry_anchors`；
  - 海运内部海洋格采用对称 `resolve_wet_ocean_anchors`：仅对 `cell.site` 落入 `DryLand` 的少数近岸海格（基线实测仅 `0.7%–1.0%`）批量查询 `ATLAS_SUPPORT_DEPTH = 2` 求积叶中心，取最近 `SurfaceWaterKind::Ocean` 叶中心；
  - 海运路段执行 3 轮锚定球面 Chaikin 后批量核查内部点，若落入干地则回退未平滑折线；
  - 内河航道直接沿通航河格锚点做轻量锚定 Chaikin（与自然河流河道紧密贴合，不与陆路重叠）；
  - 海运与内河同样走 `project_spherical_arc_split_at_seam` 完成 `±π` 中央经线真切分，并逐小段累计**球面弧长相位 `arc_start_rad`** 供着色器连续虚线使用。

### 4.2 GPU 着色器与分层绘制（`assets/shaders/spherical_field.wgsl` + `src/gpu/spherical/renderer.rs`）
- **零新增渲染管线**：复用现有 `road_map_pipeline` / `road_globe_pipeline`，新增独立缓冲 `waterway_map_buffer` / `waterway_globe_buffer`（由 `waterways_visible` 独立门控），在**河流之后、陆路之前**绘制。
- **SSOT 色板（`src/view/palette.rs`）**：
  - `WATERWAY_SEA_MAJOR_LINEAR`：明象牙白（配深海墨描边 `WATERWAY_SEA_CASING_LINEAR`，经典地图集航线风格，在深海藏青与近海浅蓝陆架上均具高亮度与零色相干涉）；
  - `WATERWAY_SEA_MINOR_LINEAR`：柔和暖珍珠白（缩放渐显）；
  - `WATERWAY_RIVER_LINEAR`：清透湖水青金／碧青虚线（在深蓝自然河线上清晰可读且不喧宾夺主）。
- **连续屏幕等长虚线 SDF（`spherical_field.wgsl`）**：
  - `HumanRoadLodTier` 扩展为：`0=TrunkCasing`、`1=TrunkCore`、`2=Regional`、`3=Local`、`4=SeaMajor`、`5=SeaMinor`、`6=River`；
  - `arc_start_rad` 经现有未使用槽位传入（2D：`width_vector.x`；3D：`length`），在片段着色器计算 `s_px = input.dash_phase_px + input.local_px.x` 施加平滑抗锯齿虚线掩码（`SeaMajor` 长航海虚线 `6.5 / 11.5 px`、`SeaMinor` 细虚线 `4.5 / 9.5 px` 且 `< 300 px/rad` 隐藏、`River` 精细航道虚线 `4.0 / 7.5 px`）；
  - 港口聚落标记保持既有三档等级轮廓清晰，并通过检视器与图例直观体现港口身份。

### 4.3 UI 开关、同源拾取、图例与检视器（`src/ui/spherical.rs`）
- **「要素」菜单独立开关**：新增 **`水运航道（海运·内河）`**（默认开启，走 `SphericalCanvasAction::SetWaterwaysVisible`，仅在 CivAtlas 有路网文档上显示）。
- **图例符号（SSOT 调色板绘制）**：当开启水运航道时，在地图右下角矢量图例新增虚线图例项 **`主航线`**、**`支航线(放大)`**、**`内河航道`**。
- **同源屏幕空间拾取**：`human_route_visible_at_px_per_rad` 同步覆盖 `SeaMajor` / `SeaMinor`（与着色器 `300 px/rad` 阈值同源）/ `River`，且拾取时分别受 `show_roads`（陆路）与 `show_waterways`（水运）门控，确保看见即点中、隐藏不误点。
- **右侧检视器**：
  - 选中水运路段时标题 pill 显示 `海运 #id` 或 `河运 #id`，展示航线类型、物理里程、陆路等效旅行代价、Brandes 引力客流与起讫港口／航道交汇点；
  - 选中聚落或格元时展示 `port_kind`（海港 / 河港 / 河海联运港）与分模式连通度（`陆路 N 条 · 水运 M 条`）。

---

## 5. 最小充分验证计划与用户 UI 验收步骤

### 5.1 自动化测试矩阵
1. **合成受控单元测试**：
   - **严禁跨分水岭跳河**：两条相邻平行大河各有一城但分属不同流域，断言产出 `0` 条跨流域内河边；
   - **严禁海运陆上抄近道**：1 格地峡分隔东西两片海域，两港隔地峡相邻，断言海运绕行海洋（或无路径），绝不穿越地峡陆格；
   - **海陆竞争**：同陆块平直短海岸（陆路胜、不开海运）vs 陡峭山脉／深海湾阻隔海岸（海运胜）；
   - **湖泊通航**：开敞湖连通上下游通航河道 + 闭湖连接两座湖岸聚落；
   - **多式联运 Brandes 守恒**：双岛跨海 + 河海联运合成图，验证 `|LHS - RHS| <= 1e-6 * RHS` 与跨海可达对正确贡献过境流量；
   - **快照校验**：验证同边陆路+内河合法、同模式重边报错、海运内部出现陆格报错、内河出现非河/非湖边报错；
   - **配方兼容**：确认 `HUMAN_SETTLEMENT_ROUTES_MODEL_VERSION = 2` 令旧 CivAtlas 配方报 `UpgradeRequired`，旧 Formation 保持 `Exact`。
2. **Release 双种子实测验收（`42`、`27276201`）**：
   - `validate_against()` 全通过、M3a 增量耗时与总耗时落入预算、孤岛与主要大陆跨海连通率、`SeaMajor / SeaMinor / River` 数量与流量分布。
3. **工程门禁**：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo check --target wasm32-unknown-unknown --all-features --lib` 及目标单元测试套件。

### 5.2 用户 UI 验收步骤
1. 运行 `cargo run --release --bin sekai`，加载默认 Civ Atlas 种子 `42`（及切换 `27276201`）；
2. 在地形底图上确认「要素」菜单中的 **「水运航道（海运·内河）」** 与 **「道路网络」** 可分别独立开关，右下角图例同步显示虚线航线与内河航道符号；
3. 观察 **2D 地图** 与 **3D 地球仪**：
   - 远洋主航线（`SeaMajor`）呈清晰虚线连接各大洲与岛群，绕过极地海冰区与半岛，不切过陆地；拖动中央经线确认跨 `±180°` 接缝连续无断口；
   - 放大海岸与群岛观察 `SeaMinor` 近岸／岛屿支线平滑渐显，大河干流上可见通航内河航道直达入海口与海运衔接；
4. 点击海运航线、内河航道与河海枢纽大都市，确认平滑曲线精准命中，右侧检视器如实显示港口身份（海港 / 河港 / 河海联运港）、陆路与水运连通数、里程、等效代价与 Brandes 引力客流。

---

## 6. 每项承重技术的出处

- **前现代海运／内河／陆运成本比与港口换装模型**：Scheidel, W. (2014), "The shape of the Roman world: modelling imperial connectivity", *Journal of Roman Archaeology* 27, 7–32（ORBIS Stanford Geospatial Network Model：海运 ≈ 陆运 `1/4–1/5`，内河平均 ≈ `1/3–2/5`，港口换装固定代价）。
- **海冰通航温度基准**：UNESCO (1978) / Millero (1978) 标准海水冰点 `-1.8 °C`（复用 M1 SSOT `SEAWATER_FREEZING_POINT_C` 与 `ocean_cell_is_ice_free`）。
- **通航内河严格沿河邻接与开敞湖提升**：`Azgaar/Fantasy-Map-Generator` @ `d28e477`（MIT，`docs/prd/navigable-river-routes.md`、`routes-generator.ts`）。
- **离岸环距倍率、跨海多源 Voronoi 邻港图与同陆块 `2.5×` 海陆竞争**：`guaner-334/civ-atlas` @ `4b66a21`（AGPL-3.0-only，`src/gen/civ/routes.ts`）；Mehlhorn (1988), *IPL* 27(3)；Urquhart (1980)；Althöfer et al. (1993)。
- **多式联运引力客流与逆序依赖累积**：Zipf (1946)；Tobler & Wineburg (1971)；Brandes (2001), *J. Math. Sociol.* 25(2), 163–177。
- **球面锚定平滑**：Chaikin (1974), *CGIP* 3(4), 346–349。

---

## 7. 作者先验与开放参数声明（按 `AGENTS.md` 出处纪律）

以下参数基于 ORBIS 区间与两颗基准种子实测先定默认值，全部归口 `src/world/human/constants.rs`，若 UI 验收中需调优仅改常量并升版本：
1. **`ORBIS_SEA_COST_RATIO = 0.25`**、**`ORBIS_RIVER_COST_RATIO = 0.38`**、**`PORT_TRANSFER_COST_KM = 250.0`**：取自 Scheidel (2014) ORBIS 历史运价区间中值与 136 km 网格尺度匹配值（约 2 格平地陆运换装开销）。
2. **`SEA_MAX_RAW_COST_KM = 9_000.0`**：在种子 `42`、`27276201` 实测跨陆块 `p90 ≈ 5,890 km`，`9,000` 仅剔除每行星 2 条极端跨空洋长航段，同时维持 `98.3%–100%` 有港陆块连通率。
3. **`SEA_MAJOR_FLOW_LENGTH_SHARE = 0.45`** 与 **`SEA_MINOR_FADE_START_PX_PER_RAD = 300.0`**：控制全局视图与放大视图的海运层次疏密，待用户实机目视确认。
