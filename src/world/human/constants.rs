//! Single-source-of-truth constants for the M1 human-geography base layer.
//!
//! Every constant cites its academic/industrial source or empirical measurement
//! in `docs/superpowers/measurements/2026-12-02-human-geography-baseline.md`
//! and `docs/superpowers/specs/2026-12-02-cities-and-roads-m1-m2-design.md`.

/// Identity version for the M1 `HabitatStage` artifact and fingerprint.
///
/// Bump whenever M1 habitability, static land-route costs, or pass detection
/// changes published output (`AGENTS.md` artifact versioning rule).
pub const HUMAN_HABITAT_MODEL_VERSION: u32 = 1;

/// Minimum dry-land fraction required for a cell to be habitable or traversable.
///
/// Cells below this threshold are overwhelmingly covered by fine-bed lakes or
/// marine embayments and receive `HabitabilityVeto::InsufficientDryLand`.
pub const HABITABILITY_MIN_DRY_FRACTION: f32 = 0.05;

/// Köppen–Geiger class index for polar ice cap (`EF`) in
/// `crate::world::natural::classify_koppen_peel_2007`
/// (Peel, Finlayson & McMahon 2007, *HESS* 11, 1633–1644, Table 1).
pub const KOPPEN_ICE_CAP_CLASS: u32 = 14;

/// Annual precipitation split (mm/yr) separating cold desert from temperate
/// grassland inside Whittaker's combined `temperate_grassland_desert` polygon
/// (author prior calibrated to semi-arid climate scale; spec §3.1 & §8.4).
pub const COLD_DESERT_ANNUAL_PRECIP_MM: f64 = 250.0;

/// Annual precipitation split (mm/yr) separating tropical seasonal forest from
/// savanna inside Whittaker's combined `tropical_seasonal_forest_savanna`
/// polygon (spec §3.1).
pub const TROPICAL_MONSOON_ANNUAL_PRECIP_MM: f64 = 1_000.0;

/// Agricultural base habitability for tundra (Civ Atlas `biomes.ts`, Azgaar scale).
pub const HABITABILITY_BIOME_TUNDRA: f32 = 4.0;
/// Agricultural base habitability for boreal forest (Civ Atlas `biomes.ts`).
pub const HABITABILITY_BIOME_BOREAL_FOREST: f32 = 12.0;
/// Agricultural base habitability for cold desert (Civ Atlas `biomes.ts`).
pub const HABITABILITY_BIOME_COLD_DESERT: f32 = 10.0;
/// Agricultural base habitability for temperate grassland (Civ Atlas `biomes.ts`).
pub const HABITABILITY_BIOME_TEMPERATE_GRASSLAND: f32 = 35.0;
/// Agricultural base habitability for woodland/shrubland (Mediterranean prior; spec §3.1).
pub const HABITABILITY_BIOME_WOODLAND_SHRUBLAND: f32 = 65.0;
/// Agricultural base habitability for temperate seasonal forest (Civ Atlas `biomes.ts`, benchmark 100).
pub const HABITABILITY_BIOME_TEMPERATE_SEASONAL_FOREST: f32 = 100.0;
/// Agricultural base habitability for temperate rain forest (Civ Atlas `biomes.ts`).
pub const HABITABILITY_BIOME_TEMPERATE_RAIN_FOREST: f32 = 60.0;
/// Agricultural base habitability for tropical rain forest
/// (Civ Atlas `biomes.ts`, reduced relative to Azgaar for leached tropical soils and disease burden).
pub const HABITABILITY_BIOME_TROPICAL_RAIN_FOREST: f32 = 35.0;
/// Agricultural base habitability for tropical seasonal/monsoon forest (Civ Atlas `biomes.ts`).
pub const HABITABILITY_BIOME_TROPICAL_MONSOON: f32 = 75.0;
/// Agricultural base habitability for savanna (Civ Atlas `biomes.ts`).
pub const HABITABILITY_BIOME_SAVANNA: f32 = 30.0;
/// Agricultural base habitability for subtropical desert (Civ Atlas `biomes.ts`).
pub const HABITABILITY_BIOME_SUBTROPICAL_DESERT: f32 = 4.0;

/// Fixed physical reference river discharge in cubic metres per second.
///
/// Anchored to the default published river floor (`250.2 m³/s` measured on
/// seeds 42 and 27276201; baseline §3) so irrigation does not over-credit tiny streams.
pub const RIVER_DISCHARGE_REF_M3_S: f64 = 250.0;

/// Major-river discharge threshold (`6 × RIVER_DISCHARGE_REF_M3_S = 1,500 m³/s`).
///
/// Mirrors Civ Atlas's `6× threshold` ratio and sits at the Strahler 1/2
/// boundary (`p60–p65`, channel width `~190 m`) on Sekai's baseline worlds (§3).
pub const MAJOR_RIVER_DISCHARGE_M3_S: f64 = 6.0 * RIVER_DISCHARGE_REF_M3_S;

/// Logarithmic multiplier for river freshwater habitability (Civ Atlas `habitat.ts`).
pub const HABITABILITY_RIVER_LOG_SCALE: f64 = 12.0;
/// Cap on direct river freshwater habitability before arid-climate weighting (Civ Atlas `habitat.ts`).
pub const HABITABILITY_RIVER_MAX_BONUS: f32 = 40.0;
/// Spillover fraction applied when a dry land cell borders a river cell at 136 km scale (Civ Atlas `habitat.ts`).
pub const HABITABILITY_RIVER_NEIGHBOR_FACTOR: f32 = 0.75;

/// Annual precipitation (mm/yr) below which river irrigation receives full weight `1.0`
/// (Civ Atlas `habitat.ts`).
pub const IRRIGATION_ARID_PRECIP_MM: f64 = 600.0;
/// Annual precipitation (mm/yr) above which river irrigation weight bottoms out at
/// [`IRRIGATION_HUMID_WEIGHT`] (Civ Atlas `habitat.ts`).
pub const IRRIGATION_HUMID_PRECIP_MM: f64 = 2_000.0;
/// Minimum river-irrigation weight in very wet climates (Civ Atlas `habitat.ts`).
pub const IRRIGATION_HUMID_WEIGHT: f32 = 0.35;

/// Alluvial plain bonus near major lowland rivers (Civ Atlas `habitat.ts`).
pub const HABITABILITY_ALLUVIAL_BONUS: f32 = 18.0;
/// Maximum exposed elevation (m) eligible for the alluvial plain bonus (Civ Atlas `habitat.ts`).
pub const ALLUVIAL_MAX_ELEVATION_M: f32 = 250.0;
/// Maximum cell mean slope (m/km) eligible for the alluvial plain bonus (Civ Atlas `habitat.ts`).
pub const ALLUVIAL_MAX_MEAN_SLOPE_M_PER_KM: f32 = 3.0;

/// Open (outflowing freshwater) lakeside habitability bonus (Azgaar `population-generator.ts` / Civ Atlas).
pub const HABITABILITY_OPEN_LAKE_BONUS: f32 = 30.0;
/// Closed (endorheic / saline) lakeside habitability bonus (Azgaar `population-generator.ts`).
pub const HABITABILITY_CLOSED_LAKE_BONUS: f32 = 10.0;
/// Minimum cell mean annual air temperature (°C) for unfrozen lakeside habitability bonus.
pub const LAKE_UNFROZEN_MIN_MAT_C: f32 = -2.0;

/// Standard seawater freezing point (°C) at 35 PSU (UNESCO 1978 / Millero 1978),
/// shared with future M3 sea-ice navigability checks.
pub const SEAWATER_FREEZING_POINT_C: f32 = -1.8;
/// Minimum ice-free months per year on at least one adjacent ocean cell for an
/// unfrozen-coast bonus (author prior; spec §3.1 & §8.4).
pub const COAST_MIN_ICE_FREE_MONTHS: u8 = 6;

/// Base unfrozen-coast habitability bonus (Azgaar / Civ Atlas).
pub const HABITABILITY_COAST_BONUS: f32 = 5.0;
/// Natural-harbor proxy bonus when a coastal cell has exactly 1 ocean neighbor
/// (Azgaar `harbor === 1` / Civ Atlas `seaN === 1`; 30–33% coastal share at 136 km, spec §8.4).
pub const HABITABILITY_NATURAL_HARBOR_BONUS: f32 = 20.0;
/// River-mouth coastal habitability bonus (Azgaar / Civ Atlas).
pub const HABITABILITY_ESTUARY_BONUS: f32 = 15.0;

/// Elevation penalty divisor in metres per habitability point (Civ Atlas `habitat.ts`).
pub const HABITABILITY_ELEVATION_PENALTY_DIVISOR_M: f32 = 150.0;
/// Mean-slope penalty multiplier in habitability points per (m/km) (Civ Atlas `habitat.ts`).
pub const HABITABILITY_SLOPE_PENALTY_PER_M_PER_KM: f32 = 1.6;
/// Maximum slope penalty deducted from habitability (Civ Atlas `habitat.ts`).
pub const HABITABILITY_SLOPE_PENALTY_MAX: f32 = 30.0;

/// Exact theoretical upper bound of `evaluate_cell_habitability`, computed as
/// the sum of every positive component cap so field validation never rejects a
/// physically valid cell (`100 + 40 + 18 + 30 + 5 + 20 + 15 = 228.0`).
pub const HABITABILITY_THEORETICAL_MAX: f32 = HABITABILITY_BIOME_TEMPERATE_SEASONAL_FOREST
    + HABITABILITY_RIVER_MAX_BONUS
    + HABITABILITY_ALLUVIAL_BONUS
    + HABITABILITY_OPEN_LAKE_BONUS
    + HABITABILITY_COAST_BONUS
    + HABITABILITY_NATURAL_HARBOR_BONUS
    + HABITABILITY_ESTUARY_BONUS;

/// Default sequential palette upper bound for displaying habitability
/// (`~p99` on baseline seeds 42 and 27276201 is `143–149`; baseline §4).
pub const HABITABILITY_DISPLAY_MAX: f32 = 150.0;

/// Macro-grid reference slope `s_c` (m/km) for the Herzog (2013, 2014)
/// quadratic slope factor `1 + (s / s_c)^2`.
///
/// Calibrated to `~p82` of land-land edge slopes on the 136 km spherical
/// Voronoi mesh (seeds 42 & 27276201: `p50=0.57–0.62`, `p75=1.62–1.76`,
/// `p90=4.03–4.07 m/km`; baseline §2; matches Civ Atlas `SLOPE_REF = 2.5`).
pub const LAND_SLOPE_REF_M_PER_KM: f64 = 2.5;
/// Maximum multiplier from the quadratic slope factor (Civ Atlas `routes.ts`).
pub const LAND_SLOPE_FACTOR_MAX: f64 = 40.0;
/// High-altitude hypoxia/cold impedance scale in metres (`1 + max(0, z_mean) / 3000`;
/// Civ Atlas `routes.ts`, author prior per spec §8.4).
pub const LAND_ALTITUDE_SCALE_M: f64 = 3_000.0;

/// Biome road-building / movement impedance multiplier (`1.0..=1.5`, Civ Atlas `routes.ts`).
pub const LAND_BIOME_IMPEDANCE_OPEN: f64 = 1.0;
/// Biome impedance for tropical seasonal forest and savanna.
pub const LAND_BIOME_IMPEDANCE_MONSOON: f64 = 1.1;
/// Biome impedance for boreal forest and temperate rain forest.
pub const LAND_BIOME_IMPEDANCE_CONIFER: f64 = 1.2;
/// Biome impedance for desert and tundra.
pub const LAND_BIOME_IMPEDANCE_ARID_TUNDRA: f64 = 1.35;
/// Biome impedance for dense tropical rain forest.
pub const LAND_BIOME_IMPEDANCE_TROPICAL_RAINFOREST: f64 = 1.5;

/// Minimum exposed elevation (m) for a cell to qualify as a mountain pass
/// (Maxwell 1870 / Peucker & Douglas 1975 4-arm topological saddle; baseline §5–§6).
pub const PASS_MIN_ELEVATION_M: f32 = 600.0;
/// Minimum flanking ridge prominence (m) on both strong high arms (baseline §6).
pub const PASS_MIN_RIDGE_PROMINENCE_M: f32 = 150.0;
/// Minimum flanking valley drop (m) on both strong low arms (baseline §6).
pub const PASS_MIN_VALLEY_DROP_M: f32 = 120.0;

// ---------------------------------------------------------------------------
// M2: Settlement Placement, Spherical Route Engine, and Gravity Tiering
// ---------------------------------------------------------------------------

/// Identity version for the M2/M3a `SettlementRouteStage` artifact and fingerprint.
///
/// Bump whenever settlement placement, overland/waterway route topology, multimodal
/// gravity flow, or tiering changes published output (`AGENTS.md` artifact versioning rule).
///
/// Version history:
/// - `1`: M2 overland settlements, bank-aware roads, and Brandes gravity tiering.
/// - `2`: M3a maritime lanes, navigable rivers/lakes, port kinds, and multimodal Brandes gravity.
/// - `3`: M4 civilization/polity mode with wilderness masking, capital hubs, border friction,
///   and settlement culture/polity attribution.
pub const HUMAN_SETTLEMENT_ROUTES_MODEL_VERSION: u32 = 3;

/// Minimum cell habitability required for standard settlement candidacy
/// (spec §4.1; Civ Atlas `regions.ts`).
pub const SETTLEMENT_MIN_HABITABILITY: f32 = 10.0;
/// Habitability saturation level at which the variable Poisson spacing radius
/// reaches its minimum scale [`SETTLEMENT_RADIUS_SCALE_MIN`] (spec §4.1).
pub const SETTLEMENT_HABITABILITY_SATURATION: f32 = 120.0;
/// Base geodesic spacing radius in kilometres for variable-radius Poisson disk
/// sampling (Bridson 2007 / Wei 2008; calibrated on 34k mesh to `~462–464` cities,
/// baseline §6 & spec §8.3).
pub const SETTLEMENT_BASE_RADIUS_KM: f64 = 460.0;
/// Maximum spacing multiplier in marginal lands (`H = 0`; Civ Atlas `regions.ts` 2.3→0.7).
pub const SETTLEMENT_RADIUS_SCALE_MAX: f64 = 2.3;
/// Minimum spacing multiplier in fertile lands (`H >= 120`; Civ Atlas `regions.ts` 2.3→0.7).
pub const SETTLEMENT_RADIUS_SCALE_MIN: f64 = 0.7;
/// Lower bound of the deterministic SplitMix64 candidate-ordering jitter (spec §4.1 & §8.3).
pub const SETTLEMENT_JITTER_MIN: f64 = 0.92;
/// Upper bound of the deterministic SplitMix64 candidate-ordering jitter (spec §4.1 & §8.3).
pub const SETTLEMENT_JITTER_MAX: f64 = 1.08;

/// Minimum cell habitability required for a chartered mountain-pass town (spec §4.1 & §8.3).
pub const PASS_TOWN_MIN_HABITABILITY: f32 = 5.0;
/// Minimum geodesic land distance (km) from existing settlements for a chartered pass town
/// (spec §4.1 & §8.3).
pub const PASS_TOWN_MIN_SPACING_KM: f64 = 220.0;

/// Minimum city count on a traversable connected landmass to qualify as a
/// **Major Landmass** (SSOT definition used by hub selection, trunk road closure,
/// and metropolis allocation; spec §4.1 & §4.3).
pub const MAJOR_LANDMASS_MIN_CITIES: usize = 8;
/// Divisor mapping a major landmass's city count to its target initial hub count
/// `k = min(n, max(2, round(n / 12)))` (spec §4.1 & §8.3).
pub const MAJOR_HUB_RATIO_DIVISOR: f64 = 12.0;
/// Spacing coefficient `0.6 * sqrt(comp_area_km2 / k)` for separating major hubs
/// on a landmass (Civ Atlas `regions.ts`; spec §4.1).
pub const MAJOR_HUB_SPACING_COEFF: f64 = 0.6;

/// Stretch factor `t = 1.6` for the Althöfer et al. (1993) greedy spanner over
/// the weighted Urquhart graph and for witness-path parallel spur suppression
/// (Civ Atlas `routes.ts` `DETOUR = 1.6`; spec §4.2).
pub const SPANNER_DETOUR_FACTOR: f64 = 1.6;
/// Build-time cost discount for traversing an already-built road edge
/// (Azgaar / Civ Atlas trunk-sharing convergence; spec §4.2).
pub const ROUTE_REUSE_MULTIPLIER: f64 = 0.5;
/// Endpoint multiplier when a node hosts a settlement (spec §4.2).
pub const ROUTE_CITY_NODE_MULTIPLIER: f64 = 1.0;
/// Endpoint multiplier when a node does not host a settlement (spec §4.2).
pub const ROUTE_OPEN_NODE_MULTIPLIER: f64 = 2.0;
/// Build-time major-river ford penalty coefficient:
/// `0.25 * L_e * sqrt(Q_e / RIVER_DISCHARGE_REF_M3_S)` (Civ Atlas `routes.ts`; spec §3.2).
pub const ROUTE_FORD_COST_COEFF: f64 = 0.25;
/// Safety margin `(1 - 1e-6)` applied to the spherical A* geodesic lower bound
/// to absorb `f32` edge-cost rounding without losing admissibility (spec §4.2).
pub const ASTAR_HEURISTIC_SAFETY: f64 = 1.0 - 1.0e-6;

/// Sub-linear mass elasticity `alpha = 0.75` for Brandes (2001) gravity flow
/// `A_i = W_i^alpha` (Zipf 1946 / Tobler & Wineburg 1971; spec §4.3 & §8.1).
pub const GRAVITY_ALPHA: f64 = 0.75;
/// Distance-decay exponent `beta = 1.5` in `F_ij = A_i A_j / (C_ij + C_0)^beta`
/// (spec §4.3 & §8.1).
pub const GRAVITY_BETA: f64 = 1.5;
/// Softening travel-cost offset `C_0 = 250.0 km` (~2 macro cells) preventing
/// short-distance divergence in gravity flow (spec §4.3 & §8.1).
pub const GRAVITY_SOFTENING_KM: f64 = 250.0;
/// Relative energy-conservation tolerance for the Brandes gravity identity
/// `|sum(flow * travel) - sum(F * C)| <= 1e-6 * sum(F * C)` (spec §4.3).
pub const GRAVITY_CONSERVATION_REL_TOL: f64 = 1.0e-6;

/// Cumulative route-length share (top 20% by flow) seeded into `Trunk` closure
/// on major landmasses (spec §4.3 & §8.2).
pub const TRUNK_FLOW_LENGTH_SHARE: f64 = 0.20;
/// Cumulative route-length share (top 55% by flow) seeded into `Regional` on
/// major landmasses (spec §4.3 & §8.2).
pub const REGIONAL_FLOW_LENGTH_SHARE: f64 = 0.55;
/// Cumulative route-length share (top 40% by flow) promoted to `Regional` on
/// minor landmasses with at least 3 route segments (spec §4.3 & §8.2).
pub const MINOR_LANDMASS_REGIONAL_SHARE: f64 = 0.40;
/// Minimum segment count on a minor landmass before promoting top corridors to `Regional`.
pub const MINOR_LANDMASS_REGIONAL_MIN_SEGMENTS: usize = 3;

/// Base connectivity factor before adding incident road tier weights
/// (Azgaar 2-tier formula generalized to 3 tiers; spec §4.3 & §8.2).
pub const SIZE_BASE_CONNECTIVITY: f64 = 0.8;
/// Connectivity weight per incident `Trunk` route segment (spec §4.3 & §8.2).
pub const SIZE_TRUNK_CONNECTIVITY_WEIGHT: f64 = 0.25;
/// Connectivity weight per incident `Regional` route segment (spec §4.3 & §8.2).
pub const SIZE_REGIONAL_CONNECTIVITY_WEIGHT: f64 = 0.12;
/// Connectivity weight per incident `Local` route segment (spec §4.3 & §8.2).
pub const SIZE_LOCAL_CONNECTIVITY_WEIGHT: f64 = 0.05;
/// Transit-centrality log multiplier weight in `1 + 0.6 * ln(1 + T) / ln(1 + T_95)`
/// (spec §4.3 & §8.2).
pub const SIZE_TRANSIT_WEIGHT: f64 = 0.6;
/// Global target share of settlements classified as `Metropolis` (~5%, major landmasses only; spec §4.3).
pub const METROPOLIS_TARGET_SHARE: f64 = 0.05;
/// Per-landmass target share of settlements classified as `RegionalCenter` (~25% including hubs; spec §4.3).
pub const REGIONAL_CENTER_TARGET_SHARE: f64 = 0.25;

// ---------------------------------------------------------------------------
// M3a: Maritime Shipping Lanes, Navigable Inland Waterways, & Multimodal Flow
// ---------------------------------------------------------------------------

/// Maximum longitudinal river-reach slope (`m/km`) eligible for pre-modern river
/// navigation; shares the physical lowland threshold [`ALLUVIAL_MAX_MEAN_SLOPE_M_PER_KM`]
/// (`3.0 m/km`, pruning mountain gorges above `~p80`; M3a baseline §2).
pub const NAVIGABLE_RIVER_MAX_SLOPE_M_PER_KM: f64 = ALLUVIAL_MAX_MEAN_SLOPE_M_PER_KM as f64;

/// Maritime sea-freight cost ratio relative to flat overland road travel
/// (ORBIS Roman transport model: Scheidel 2014, *JRA* 27, 7–32; sea ≈ 1/4–1/5 road).
pub const ORBIS_SEA_COST_RATIO: f64 = 0.25;

/// Bidirectional navigable river/lake freight cost ratio relative to flat overland
/// road travel (ORBIS Roman transport model: Scheidel 2014; average of downstream
/// ~1/6 and upstream ~1/3).
pub const ORBIS_RIVER_COST_RATIO: f64 = 0.38;

/// Fixed multimodal port transshipment cost (`km` flat-road equivalent, ~2 macro cells)
/// charged when cargo shifts between land roads and water vessels (Scheidel 2014; M3a spec §3.3).
pub const PORT_TRANSFER_COST_KM: f64 = 250.0;

/// Offshore distance-ring navigation multipliers for ocean rings `1, 2, 3, 4, 5+`
/// (`Civ Atlas` `routes.ts:SEA_DEPTH`; encourages coastal hugging over deep open sea).
pub const SEA_RING_MULTIPLIERS: [f64; 5] = [1.0, 1.0, 1.4, 2.0, 3.0];

/// Same-landmass sea-vs-land competition threshold (`Civ Atlas` `SEA_VS_LAND = 2.5`):
/// a coastal pair on the same landmass opens a sea lane only when pure static overland
/// cost exceeds `2.5 × raw_sea_cost` (M3a baseline §3).
pub const SEA_VS_LAND_COST_RATIO: f64 = 2.5;

/// Maximum single-leg ring-weighted maritime voyage cost (`km`) before pruning
/// extreme empty-ocean crossings (prunes ~2 trans-ocean outliers while preserving
/// `98.3%–100%` port-landmass connectivity; M3a baseline §3).
pub const SEA_MAX_RAW_COST_KM: f64 = 9_000.0;

/// Cumulative sea-lane length share (top 45% by multimodal gravity flow) promoted
/// to `RouteTier::SeaMajor` (M3a spec §3.3 & §7).
pub const SEA_MAJOR_FLOW_LENGTH_SHARE: f64 = 0.45;

/// Connectivity weight per incident `SeaMajor` maritime corridor in settlement `size_index`.
pub const SIZE_SEA_MAJOR_CONNECTIVITY_WEIGHT: f64 = 0.22;
/// Connectivity weight per incident `SeaMinor` maritime feeder lane in settlement `size_index`.
pub const SIZE_SEA_MINOR_CONNECTIVITY_WEIGHT: f64 = 0.08;
/// Connectivity weight per incident `River` navigable inland waterway in settlement `size_index`.
pub const SIZE_RIVER_CONNECTIVITY_WEIGHT: f64 = 0.14;

// ---------------------------------------------------------------------------
// M4: Natural Geographic Regions, Climate-Constrained Cultures, & Polities
// ---------------------------------------------------------------------------

/// Identity version for the M4 `CivilizationStage` artifact and fingerprint.
///
/// Bump whenever natural region partitioning, culture expansion, polity founding,
/// territorial claims, or graph coloring changes published output (`AGENTS.md`
/// artifact versioning rule).
pub const HUMAN_CIVILIZATION_MODEL_VERSION: u32 = 1;

/// Base geodesic spacing radius (km) for M4 natural geographic region seeding
/// (`~850–1,000` regions across ~34k cells, matching Civ Atlas `regions.ts` granularity).
pub const REGION_BASE_RADIUS_KM: f64 = 300.0;
/// Maximum region-spacing multiplier in low-habitability deserts and tundra.
pub const REGION_RADIUS_SCALE_MAX: f64 = 2.0;
/// Minimum region-spacing multiplier in fertile lowlands (`H >= 120`).
pub const REGION_RADIUS_SCALE_MIN: f64 = 0.75;
/// Extra region-growth impedance when crossing a major river (`Q >= MAJOR_RIVER_DISCHARGE_M3_S`),
/// aligning natural region borders with major river courses (Civ Atlas `regions.ts`).
pub const REGION_MAJOR_RIVER_PENALTY: f64 = 2.2;
/// Extra region-growth impedance when crossing a Whittaker potential-biome boundary,
/// aligning natural region borders with ecological transitions (Civ Atlas `regions.ts`).
pub const REGION_BIOME_CHANGE_PENALTY: f64 = 1.35;
/// Number of Azgaar-style cellular border smoothing passes applied after region growth
/// (Azgaar `states-generator.ts:normalize` / Civ Atlas `regions.ts`).
pub const REGION_NORMALIZE_PASSES: usize = 2;
/// Maximum ice-free ocean BFS steps connecting two coastal regions across straits or bays.
pub const REGION_SEA_HOP_MAX_STEPS: u8 = 6;
/// Maximum ocean steps considered a narrow strait crossable by non-maritime cultures/states.
pub const REGION_NARROW_STRAIT_MAX_STEPS: u8 = 2;

/// Minimum region mean elevation (m) for classifying a highland ecological culture archetype.
pub const CULTURE_HIGHLAND_MIN_ELEVATION_M: f32 = 1_000.0;
/// Minimum region mean habitability required to host a culture hearth (cradle of civilization).
pub const CULTURE_HEARTH_MIN_HABITABILITY: f32 = 22.0;
/// Minimum region mean habitability required for a reached region to be settled rather
/// than uninhabited wilderness (`culture_id = None`; Civ Atlas `cultures.ts`).
pub const CULTURE_SETTLED_MIN_HABITABILITY: f32 = 8.0;
/// Target habitable area (`km^2`) per culture hearth globally (~18–24 cultures per Earth-sized world).
pub const CULTURE_HEARTH_AREA_PER_CULTURE_KM2: f64 = 6_500_000.0;
/// Minimum spherical great-circle separation (km) between culture hearths before fallback relaxation.
pub const CULTURE_HEARTH_MIN_SPACING_KM: f64 = 2_200.0;
/// Temperature-difference deadband (`°C`) within which a culture expands without climate penalty
/// (Turchin, Adams & Hall 2006; Civ Atlas `cultures.ts` `|T - T_hearth| > 6 °C`).
pub const CULTURE_CLIMATE_TOLERANCE_C: f64 = 6.0;
/// Temperature-difference doubling step (`°C`): beyond [`CULTURE_CLIMATE_TOLERANCE_C`],
/// each additional `5 °C` halves cultural expansion speed (`×2` cost; Civ Atlas `cultures.ts`).
pub const CULTURE_CLIMATE_DOUBLING_STEP_C: f64 = 5.0;
/// Maximum cumulative weighted expansion cost (`km eq`) from a culture hearth before stopping,
/// leaving remote polar/desert/mountain fringes as uninhabited wilderness.
pub const CULTURE_MAX_EXPANSION_COST_KM: f64 = 7_500.0;

/// Minimum region mean habitability required to found a state capital.
pub const POLITY_CAPITAL_MIN_HABITABILITY: f32 = 28.0;
/// Target settled habitable area (`km^2`) per state capital globally (~20–28 polities).
pub const POLITY_AREA_PER_CAPITAL_KM2: f64 = 5_000_000.0;
/// Minimum spherical great-circle separation (km) between state capitals.
pub const POLITY_CAPITAL_MIN_SPACING_KM: f64 = 1_650.0;
/// Boulding (1962) Loss-of-Strength Gradient e-folding reach (`km`) from a state capital:
/// marginal governance cost scales with `exp(d_cap / POLITY_REACH_KM)`.
pub const POLITY_REACH_KM: f64 = 2_400.0;
/// Cross-culture governance friction multiplier when a polity expands into a region of
/// a different culture (Civ Atlas `polities.ts` `OTHER_CULTURE = 2.5`).
pub const POLITY_FOREIGN_CULTURE_PENALTY: f64 = 2.5;
/// Maximum cumulative governance cost (`km eq`) beyond which a polity stops projecting authority.
pub const POLITY_MAX_GOVERNANCE_COST_KM: f64 = 9_500.0;
/// Minimum territorial value-to-cost threshold for `wants(polity, region)` gating:
/// settled regions whose economic/strategic value falls below this governance hurdle stay
/// stateless tribal frontier lands (`polity_id = None`; Civ Atlas `polities.ts`).
pub const POLITY_MIN_CLAIM_VALUE_PER_REACH: f64 = 16.0;
/// Static overland road-cost multiplier on edges crossing between distinct polities
/// (or state <-> stateless frontier) in `HumanGeographyMode::Civilization`, concentrating
/// international traffic onto strategic passes and border gateways.
pub const POLITY_BORDER_CROSSING_PENALTY: f32 = 1.45;
/// Number of distinct curated cartographic atlas hues available for Welsh-Powell graph coloring
/// of adjacent cultures and polities (matched by `view::palette::POLITY_ATLAS_PALETTE`).
pub const CIVILIZATION_PALETTE_SLOTS: u8 = 16;

// ---------------------------------------------------------------------------
// M5: Procedural Toponymy
// ---------------------------------------------------------------------------

/// Identity version for the M5 `ToponymyStage` artifact and fingerprint.
///
/// Bump whenever the phoneme inventory, transliteration table, language sampling,
/// word building, or naming order changes any published name (`AGENTS.md` artifact
/// versioning rule).
pub const HUMAN_TOPONYMY_MODEL_VERSION: u32 = 2;
/// Minimum Latin length of a specific name. O'Leary's naming-language default is 5; lowered
/// to 4 so two-syllable names whose Chinese form is two characters remain reachable
/// (M5 spec §2.4).
pub const TOPONYM_MIN_LATIN_CHARS: usize = 4;
/// Maximum Latin length of a specific name (O'Leary naming-language default `maxchar = 12`).
pub const TOPONYM_MAX_LATIN_CHARS: usize = 12;
/// Minimum Chinese transliteration length (characters) of a specific name.
pub const TOPONYM_MIN_ZH_CHARS: usize = 2;
/// Maximum Chinese transliteration length (characters) of a specific name; an author prior
/// bounding map label length (M5 spec §8 open question 1).
pub const TOPONYM_MAX_ZH_CHARS: usize = 5;
/// Maximum candidate names drawn per `makeName` call before generation reports exhaustion
/// (bounded replacement for O'Leary's unbounded retry loop).
pub const TOPONYM_MAX_NAME_ATTEMPTS: usize = 4_096;
/// Maximum draws when coining one fresh syllable or word before reusing existing morphemes.
pub const TOPONYM_MAX_SYLLABLE_ATTEMPTS: usize = 64;
/// Minimum exposed elevation (m) of a mountain-range cell: the Kapos et al. (2000, UNEP-WCMC
/// *Developing a map of the world's mountain forests*) mountain classes 1–3, the only classes
/// defined without a slope or local-relief term, which ~120 km truth cells cannot resolve.
/// Measured share of land at this threshold: 4.7% (seed 42) and 6.1% (seed 27276201).
pub const RANGE_MIN_ELEVATION_M: f32 = 2_500.0;
/// Minimum truth-layer cells of a named range, sea, or river main stem: fewer cells leave the
/// feature's extent and direction unresolved on truth layer T (2026-11-03 truth-scope rule).
pub const NAMED_FEATURE_MIN_CELLS: usize = 4;
/// Ocean-basin persistence merge ratio: two basins meeting at a strait whose distance to
/// coast is at least this fraction of the smaller basin's inner radius are one water body
/// (persistence simplification, Edelsbrunner, Letscher & Zomorodian 2002). An author prior:
/// measured basin counts 49/25 (seeds 42/27276201) here versus 99/58 at 0.85 (oceans
/// fragment) and 39/16 at 0.4 (marginal seas merge away); M5 spec §8 open question 4.
pub const SEA_PERSISTENCE_RATIO: f64 = 0.55;
/// Smallest water body called an ocean (洋) rather than a sea (海): the Arctic Ocean, the
/// smallest IHO ocean, at 15.558 million km^2 (Eakins & Sharman 2010, ETOPO1 volumes).
pub const OCEAN_MIN_AREA_KM2: f64 = 15_558_000.0;

// ---------------------------------------------------------------------------
// M3b: Mineral-Settlement Catchment, Mining Spurs, & Multimodal Resource Trade
// ---------------------------------------------------------------------------

/// Identity version for the M3b `ResourceTradeSnapshot` artifact and fingerprint.
///
/// Bump whenever deposit-to-settlement catchment, mining spur routing, commodity
/// gravity allocation, or strategic corridor classification changes published output
/// (`AGENTS.md` artifact versioning rule).
pub const HUMAN_RESOURCE_TRADE_MODEL_VERSION: u32 = 1;

/// Maximum overland static travel cost (`km` flat-road equivalent, ~4–5 Voronoi hops)
/// for binding an inland mineral deposit to its nearest reachable mining town
/// (Von Thünen 1826 / Christaller 1933 hinterland catchment; M3b spec §2.1).
pub const MINERAL_MINING_MAX_COST_KM: f64 = 650.0;

/// Maximum great-circle distance (`km`) for binding a shallow continental-shelf mineral
/// deposit to its nearest coastal settlement (M3b spec §2.1).
pub const MINERAL_OFFSHORE_MAX_DIST_KM: f64 = 420.0;

/// Exponential haulage-distance decay scale (`km` road-eq) attenuating remote deposit
/// effective output at its host settlement (author prior calibrated to 136 km mesh; M3b spec §2.1).
pub const MINERAL_MINING_DECAY_KM: f64 = 320.0;

/// Cumulative route-length share (top 18% of trade-carrying routes by commodity flow)
/// highlighted as strategic resource trade corridors (M3b spec §2.3).
pub const STRATEGIC_TRADE_CORRIDOR_SHARE: f64 = 0.18;

/// Relative mass-conservation tolerance for Wilson (1967) production-constrained commodity
/// flow allocation (`|sum_j F_ij(m) - S_i(m)| <= 1e-5 * S_i(m)`; M3b spec §2.3).
pub const RESOURCE_TRADE_CONSERVATION_REL_TOL: f64 = 1.0e-5;

/// Monotonic output multiplier by mineral ore-grade tier (author prior aligned with
/// `MineralGrade` in `src/world/natural/minerals.rs`; M3b spec §2.1).
pub const fn mineral_grade_output_multiplier(grade: crate::world::natural::MineralGrade) -> f64 {
    use crate::world::natural::MineralGrade;
    match grade {
        MineralGrade::Poor => 0.55,
        MineralGrade::Moderate => 1.00,
        MineralGrade::Rich => 1.60,
        MineralGrade::Bonanza => 2.50,
    }
}

/// Strategic trade-value weight by mineral category (author prior; M3b spec §2.1).
pub const fn mineral_category_trade_weight(
    category: crate::world::natural::MineralCategory,
) -> f64 {
    use crate::world::natural::MineralCategory;
    match category {
        MineralCategory::Metal => 1.20,
        MineralCategory::Precious => 1.60,
        MineralCategory::Energy => 1.10,
        MineralCategory::Industrial => 0.90,
        MineralCategory::Fantasy => 1.80,
    }
}
