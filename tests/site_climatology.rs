//! Site climatology export contracts (spec 2026-10-26 §9.1).
//!
//! Synthetic P4 snapshots on one Draft-sized geodesic surface isolate the
//! export's own contracts — area weighting, anchor-basis wind projection,
//! footprint widening, explicit capability degradation, byte determinism and
//! anchor recommendation — without solving P4, which no contract here needs.

use std::sync::OnceLock;

use sekai::generators::natural::circulation::CubedSphereGrid;
use sekai::generators::natural::{
    climate_grid_spacing_m, eady_growth_rate_per_day, global_circulation_model_fingerprint,
    recommend_site_anchors, sample_site_climatology, sample_site_climatology_grid,
    SiteClimatologyInputs,
};
use sekai::generators::spatial::GeodesicVoronoiBuilder;
use sekai::world::natural::{
    expected_global_circulation_dense_state_bytes, priestley_taylor_pet_mm_day,
    saturation_specific_humidity_kg_kg, site_climatology_fingerprint, ClimateBudgetReport,
    ClimateCapabilitySet, ClimateCheckpoint, ClimateLayerLayout, ClimateModelProfile,
    ClimateQuantizationId, ClimateRemapReport, ClimateSolveReport, GlobalCirculationFields,
    GlobalCirculationSnapshot, MonthlyScalarField, MonthlyVector3Field, NaturalQualityProfile,
    ProductionIntegratorId, SiteAvailability, SiteCapabilityId, SiteCapabilityReason,
    SiteClimatology, SiteClimatologyError, SiteClimatologySource, SiteRegion, SiteSubstitute,
    SurfaceWaterField, SurfaceWaterKind, ANCHOR_INLAND_MIN_CLIMATE_SPACINGS,
    ANCHOR_RECOMMENDATION_COUNT, CLIMATE_OROGRAPHIC_LAPSE_RATE_C_PER_M,
    GLOBAL_CIRCULATION_SCHEMA_V2, SITE_CLIMATOLOGY_GRID_SCHEMA_VERSION,
    SITE_CLIMATOLOGY_SCHEMA_VERSION, WET_DAY_THRESHOLD_MM,
};
use sekai::world::spatial::{
    canonical_east_north_basis, central_angle, latitude_longitude_radians,
    SphericalSurfaceSnapshot, SurfaceRef,
};
use sekai::world::{CellId, Meters, SphericalSpaceSpec};

const FACE_RESOLUTION: u16 = 24;

fn surface() -> &'static SphericalSurfaceSnapshot {
    static SURFACE: OnceLock<SphericalSurfaceSnapshot> = OnceLock::new();
    SURFACE.get_or_init(|| {
        GeodesicVoronoiBuilder::build(&SphericalSpaceSpec {
            radius: Meters::new(6_371_000.0).unwrap(),
            target_cell_count: NaturalQualityProfile::Draft.authoritative_target_cell_count(),
        })
        .unwrap()
    })
}

fn scalar(count: usize, value: f32) -> MonthlyScalarField {
    MonthlyScalarField::from_values(vec![[value; 12]; count]).unwrap()
}

/// A per-cell tangent field `east_weight * east + north_weight * north`.
fn local_vectors(surface: &SphericalSurfaceSnapshot, east_north: [f64; 2]) -> MonthlyVector3Field {
    MonthlyVector3Field::from_values(
        surface
            .cells()
            .iter()
            .map(|cell| {
                let (east, north) = canonical_east_north_basis(cell.centroid);
                let vector: [f32; 3] = std::array::from_fn(|axis| {
                    (east_north[0] * east[axis] + east_north[1] * north[axis]) as f32
                });
                [vector; 12]
            })
            .collect(),
    )
    .unwrap()
}

/// Upper minus lower, component by component, as P4's shear identity requires.
fn exact_shear(upper: &MonthlyVector3Field, lower: &MonthlyVector3Field) -> MonthlyVector3Field {
    MonthlyVector3Field::from_values(
        upper
            .values()
            .iter()
            .zip(lower.values())
            .map(|(upper, lower)| {
                std::array::from_fn(|month| {
                    std::array::from_fn(|axis| upper[month][axis] - lower[month][axis])
                })
            })
            .collect(),
    )
    .unwrap()
}

fn snapshot(
    surface: &SphericalSurfaceSnapshot,
    profile: ClimateModelProfile,
) -> GlobalCirculationSnapshot {
    let count = surface.cells().len();
    let fields = match profile {
        ClimateModelProfile::C2LayeredV1 => GlobalCirculationFields::new_c2(
            local_vectors(surface, [1.0, 0.0]),
            local_vectors(surface, [1.0, 2.0]),
            exact_shear(
                &local_vectors(surface, [1.0, 2.0]),
                &local_vectors(surface, [1.0, 0.0]),
            ),
            local_vectors(surface, [0.0, 0.0]),
            scalar(count, 12.0),
            scalar(count, 15.0),
            vec![0.1; count],
            scalar(count, 240.0),
            scalar(count, 240.0),
            scalar(count, 8.0),
            scalar(count, 900.0),
            scalar(count, 0.008),
            scalar(count, 0.0),
            scalar(count, 2.0),
            scalar(count, 0.5),
            scalar(count, 0.0),
            scalar(count, 0.0),
            scalar(count, 0.0),
            scalar(count, 0.0),
            scalar(count, 4.0),
        ),
        ClimateModelProfile::C1SingleLayerV1 => GlobalCirculationFields::new_c1(
            local_vectors(surface, [1.0, 0.0]),
            local_vectors(surface, [0.0, 0.0]),
            scalar(count, 12.0),
            scalar(count, 15.0),
            vec![0.1; count],
            scalar(count, 240.0),
            scalar(count, 240.0),
            scalar(count, 0.008),
            scalar(count, 0.0),
            scalar(count, 2.0),
            scalar(count, 0.5),
            scalar(count, 0.0),
            scalar(count, 0.0),
        ),
        ClimateModelProfile::DiagnosticSeasonalV1 => {
            unreachable!("synthetic cubed-sphere site fixture tests C1 and C2")
        }
    }
    .unwrap();
    let checkpoint = ClimateCheckpoint::new(
        NaturalQualityProfile::Draft,
        profile,
        ProductionIntegratorId::SplitExplicitRk3V1,
        *CubedSphereGrid::new(FACE_RESOLUTION, surface.radius().get())
            .unwrap()
            .fingerprint(),
        [2; 32],
        global_circulation_model_fingerprint(profile),
        [3; 32],
        ClimateQuantizationId::DeterministicF64V1,
        24,
        fields.fingerprint(),
    )
    .unwrap();
    GlobalCirculationSnapshot::new(
        GLOBAL_CIRCULATION_SCHEMA_V2,
        SurfaceRef::for_spherical(surface),
        ClimateLayerLayout::for_profile(profile),
        ProductionIntegratorId::SplitExplicitRk3V1,
        ClimateCapabilitySet::for_profile(profile),
        checkpoint,
        ClimateSolveReport::new(
            2,
            24,
            192,
            0,
            1.0,
            1.0e-5,
            0.41,
            expected_global_circulation_dense_state_bytes(
                NaturalQualityProfile::Draft,
                profile,
                count as u32,
            )
            .unwrap(),
        )
        .unwrap(),
        ClimateBudgetReport::new(1.0e-10, 2.0e-10, 3.0e-10, 4.0e-9, 5.0e-10).unwrap(),
        ClimateRemapReport::new(1.0e-13, 2.0e-13, 3.0e-13, 4.0e-13, 5.0e-8, 100, 100).unwrap(),
        fields,
    )
    .unwrap()
}

/// Ocean south of 20°S, a lake cluster near 60°N, dry land elsewhere; a
/// smooth deterministic relief so recommendations have something to rank.
fn surface_water(surface: &SphericalSurfaceSnapshot) -> SurfaceWaterField {
    SurfaceWaterField::from_kinds(
        surface
            .cells()
            .iter()
            .map(|cell| {
                let (latitude, longitude) = latitude_longitude_radians(cell.centroid);
                if latitude < (-20.0_f64).to_radians() {
                    SurfaceWaterKind::Ocean
                } else if (latitude - 60.0_f64.to_radians()).abs() < 0.05 && longitude.abs() < 0.1 {
                    SurfaceWaterKind::Lake
                } else {
                    SurfaceWaterKind::DryLand
                }
            })
            .collect(),
    )
}

fn elevation(surface: &SphericalSurfaceSnapshot) -> Vec<f32> {
    surface
        .cells()
        .iter()
        .map(|cell| {
            let [x, y, z] = cell.centroid.components();
            (1_500.0 * (7.0 * x).sin() * (5.0 * y).cos() + 800.0 * (9.0 * z).sin()) as f32
        })
        .collect()
}

fn source() -> SiteClimatologySource {
    SiteClimatologySource {
        terrain_source: sekai::world::natural::SiteTerrainSource::Formation,
        fixed_terrain_scale: None,
        world_seed: 42,
        surface_fingerprint: "surface".to_owned(),
        build_result_hash: "build".to_owned(),
        graph_contract_version: 1,
        global_circulation_fingerprint: "p4".to_owned(),
        global_circulation_schema: GLOBAL_CIRCULATION_SCHEMA_V2,
        climate_profile: ClimateModelProfile::C2LayeredV1,
        quality_profile: NaturalQualityProfile::Draft,
        sekai_package_version: "test".to_owned(),
    }
}

/// The cell whose centroid is nearest to 45°N, 30°E.
fn midlatitude_anchor(surface: &SphericalSurfaceSnapshot) -> CellId {
    let target = sekai::world::spatial::UnitVector3::new(
        45.0_f64.to_radians().cos() * 30.0_f64.to_radians().cos(),
        45.0_f64.to_radians().cos() * 30.0_f64.to_radians().sin(),
        45.0_f64.to_radians().sin(),
    )
    .unwrap();
    surface
        .cells()
        .iter()
        .min_by(|a, b| {
            central_angle(a.centroid, target).total_cmp(&central_angle(b.centroid, target))
        })
        .unwrap()
        .id
}

fn export(profile: ClimateModelProfile) -> SiteClimatology {
    let surface = surface();
    let climate = snapshot(surface, profile);
    let water = surface_water(surface);
    let elevation = elevation(surface);
    let inputs = SiteClimatologyInputs {
        surface,
        climate: &climate,
        surface_water: &water,
        elevation_m: &elevation,
        climate_face_resolution: FACE_RESOLUTION,
    };
    let region = SiteRegion::new(midlatitude_anchor(surface), 0.0, 1.0, 8_192.0).unwrap();
    let mut src = source();
    src.climate_profile = profile;
    sample_site_climatology(&inputs, &region, src).unwrap()
}

/// Contracts: area-weighted means of uniform fields reproduce the field;
/// per-cell tangent winds project onto the anchor's east/north basis;
/// relative humidity and Eady reuse the production formulas; the Qinglan
/// mapping widens to the P4 grid; wet-day statistics stay explicitly
/// unavailable; and identical inputs serialize to identical bytes.
#[test]
fn c2_export_samples_area_weighted_anchor_projected_climate() {
    let site = export(ClimateModelProfile::C2LayeredV1);
    let region = &site.region;
    assert!(region.footprint_expanded);
    assert_eq!(region.requested_footprint_side_m, 16_384.0);
    assert_eq!(
        region.effective_footprint_side_m,
        climate_grid_spacing_m(6_371_000.0, FACE_RESOLUTION)
    );
    assert!(region.cell_count >= 2, "{}", region.cell_count);

    let latitude = region.anchor_lat_deg.to_radians();
    assert!((region.surface_albedo - 0.1).abs() < 1.0e-6);
    assert_eq!(site.climate_summary.koppen_geiger_key, "cf");
    assert!(site.climate_summary.potential_vegetation_key.is_some());
    assert!(!site.climate_summary.potential_vegetation_extrapolated);
    assert!(site.climate_summary.monsoon_wind_reversal_m_s < 1.0e-12);
    let expected_pet = priestley_taylor_pet_mm_day(12.0, 240.0);
    for month in &site.months {
        assert!((month.air_temperature_c - 12.0).abs() < 1.0e-9);
        assert!((month.precipitation_mm_day - 2.0).abs() < 1.0e-9);
        assert!(month.evaporation_mm_day.abs() < 1.0e-9);
        assert!((month.potential_evapotranspiration_mm_day - expected_pet).abs() < 1.0e-9);
        assert!((month.absorbed_shortwave_w_m2 - 240.0).abs() < 1.0e-9);
        assert!((month.outgoing_longwave_w_m2 - 240.0).abs() < 1.0e-9);
        assert!(month.sea_surface_temperature_c.is_none());
        assert!(month.surface_ocean_current_en_m_s.is_none());
        let expected_rh = f64::from(0.008_f32) / saturation_specific_humidity_kg_kg(12.0);
        assert!((month.relative_humidity - expected_rh).abs() < 1.0e-9);
        // Neighbouring cells' bases rotate slightly; the projection stays
        // within a few hundredths of the uniform local wind.
        let [east, north] = month.near_surface_wind_en_m_s;
        assert!(
            (east - 1.0).abs() < 0.02 && north.abs() < 0.05,
            "{east} {north}"
        );
        let [east, north] = month.steering_wind_en_m_s.unwrap();
        assert!(
            (east - 1.0).abs() < 0.1 && (north - 2.0).abs() < 0.1,
            "{east} {north}"
        );
        // atan2(1, 2) = 26.57° east of north.
        let bearing = month.steering_flow_toward_bearing_deg;
        assert!((bearing - 26.57).abs() < 3.0, "{bearing}");
        let shear = month.wind_shear_en_m_s.unwrap();
        let expected = eady_growth_rate_per_day(latitude, shear[0].hypot(shear[1]), 5_000.0, 12.0);
        assert_eq!(month.eady_growth_rate_per_day, Some(expected));
        assert!(month.wet_day_fraction.is_none() && month.p_wet_given_wet.is_none());
    }
    assert_eq!(site.wet_day_threshold_mm, WET_DAY_THRESHOLD_MM);
    assert_eq!(
        site.availability(SiteCapabilityId::WetDayStatistics),
        SiteAvailability::Unavailable
    );
    assert_eq!(
        site.availability(SiteCapabilityId::SteeringWind),
        SiteAvailability::Available
    );
    let coastal = site
        .capabilities
        .iter()
        .find(|status| status.id == SiteCapabilityId::CoastalOcean)
        .unwrap();
    assert_eq!(
        coastal.availability,
        SiteAvailability::EvaluatedNotApplicable
    );
    assert_eq!(
        coastal.reason,
        Some(SiteCapabilityReason::NoOceanInFootprint)
    );

    let again = export(ClimateModelProfile::C2LayeredV1);
    assert_eq!(site.to_json_bytes(), again.to_json_bytes());
    assert_eq!(
        site_climatology_fingerprint(&site.to_json_bytes()),
        site_climatology_fingerprint(&again.to_json_bytes())
    );
}

/// Contract (§3): without an upper layer the export says so explicitly and
/// names the near-surface substitute instead of leaving nulls to interpret.
#[test]
fn c1_export_degrades_vertical_quantities_explicitly() {
    let site = export(ClimateModelProfile::C1SingleLayerV1);
    for id in [
        SiteCapabilityId::SteeringWind,
        SiteCapabilityId::VerticalWindShear,
        SiteCapabilityId::EadyGrowthRate,
    ] {
        assert_eq!(site.availability(id), SiteAvailability::Unavailable);
    }
    let steering = site
        .capabilities
        .iter()
        .find(|status| status.id == SiteCapabilityId::SteeringWind)
        .unwrap();
    assert_eq!(steering.substitute, Some(SiteSubstitute::NearSurfaceWind));
    for month in &site.months {
        assert!(month.steering_wind_en_m_s.is_none());
        assert!(month.eady_growth_rate_per_day.is_none());
        let bearing = month.steering_flow_toward_bearing_deg;
        assert!((bearing - 90.0).abs() < 3.0, "{bearing}");
    }
}

/// Contract (Voxim `Docs/Weather.md` §7 item 4): every recommended anchor is
/// dry land, at least two P4 spacings from the coast, has no lake or ocean in
/// its footprint, candidates are separated and ranked by footprint relief.
#[test]
fn recommended_anchors_meet_every_inland_criterion() {
    let surface = surface();
    let climate = snapshot(surface, ClimateModelProfile::C2LayeredV1);
    let water = surface_water(surface);
    let elevation = elevation(surface);
    let inputs = SiteClimatologyInputs {
        surface,
        climate: &climate,
        surface_water: &water,
        elevation_m: &elevation,
        climate_face_resolution: FACE_RESOLUTION,
    };
    let region = SiteRegion::new(CellId::from_raw(0), 0.0, 1.0, 8_192.0).unwrap();
    let candidates = recommend_site_anchors(&inputs, &region).unwrap();
    assert_eq!(candidates.len(), ANCHOR_RECOMMENDATION_COUNT);

    let spacing = climate_grid_spacing_m(6_371_000.0, FACE_RESOLUTION);
    for pair in candidates.windows(2) {
        assert!(pair[0].assessment.footprint_relief_m >= pair[1].assessment.footprint_relief_m);
    }
    for (index, candidate) in candidates.iter().enumerate() {
        let assessment = &candidate.assessment;
        assert!(assessment.meets_criteria && assessment.footprint_dry_land_only);
        assert_eq!(assessment.footprint_lake_cells, 0);
        assert!(
            assessment.coast_distance_m.unwrap() >= ANCHOR_INLAND_MIN_CLIMATE_SPACINGS * spacing
        );
        let centroid = surface.cells()[candidate.cell.raw() as usize].centroid;
        for other in &candidates[..index] {
            let other_centroid = surface.cells()[other.cell.raw() as usize].centroid;
            assert!(central_angle(centroid, other_centroid) * 6_371_000.0 >= spacing);
        }
    }
}

/// 契约：v2 单站点导出不带 `spatial_grid` 键，v3 规则网格导出在均匀场上逐格复现原值，
/// 在存在纬向温度梯度与经向降水梯度的场上平滑单调呈现空间变化，且拒绝非法网格维数。
#[test]
fn spatial_grid_export_preserves_uniform_tracks_gradient_and_rejects_bad_dims() {
    let surface = surface();
    let water = surface_water(surface);
    let elevation = elevation(surface);

    // 1. v2 单站点导出零破坏：不序列化 spatial_grid 字段。
    let v2 = export(ClimateModelProfile::C2LayeredV1);
    assert_eq!(v2.schema_version, SITE_CLIMATOLOGY_SCHEMA_VERSION);
    assert!(v2.spatial_grid.is_none());
    let v2_text = String::from_utf8(v2.to_json_bytes()).unwrap();
    assert!(!v2_text.contains("spatial_grid"));

    // 2. 均匀场 3x3 网格逐格复现原气候，且两次导出逐字节一致。
    let uniform_climate = snapshot(surface, ClimateModelProfile::C2LayeredV1);
    let uniform_inputs = SiteClimatologyInputs {
        surface,
        climate: &uniform_climate,
        surface_water: &water,
        elevation_m: &elevation,
        climate_face_resolution: FACE_RESOLUTION,
    };
    let region = SiteRegion::new(midlatitude_anchor(surface), 0.0, 40.0, 8_192.0).unwrap();
    let v3_a = sample_site_climatology_grid(&uniform_inputs, &region, source(), 3, 3).unwrap();
    let v3_b = sample_site_climatology_grid(&uniform_inputs, &region, source(), 3, 3).unwrap();
    assert_eq!(v3_a.schema_version, SITE_CLIMATOLOGY_GRID_SCHEMA_VERSION);
    assert_eq!(v3_a.to_json_bytes(), v3_b.to_json_bytes());
    let grid = v3_a
        .spatial_grid
        .as_ref()
        .expect("v3 contains spatial_grid");
    assert_eq!((grid.nx, grid.nz), (3, 3));
    assert_eq!(grid.nodes.len(), 9);
    assert_eq!(
        grid.wind_projection,
        "tangent_vector_onto_node_east_north_v1"
    );
    assert!(!grid.sub_grid_interpolated);
    assert_eq!(
        grid.lapse_rate_c_per_m,
        CLIMATE_OROGRAPHIC_LAPSE_RATE_C_PER_M
    );
    for node in &grid.nodes {
        assert_eq!(node.months.len(), 12);
        for month in &node.months {
            assert!((month.air_temperature_c - 12.0).abs() < 1.0e-9);
            assert!((month.precipitation_mm_day - 2.0).abs() < 1.0e-9);
            assert!(
                month.steering_wind_en_m_s.is_some(),
                "C2 layered climate must expose upper steering wind on grid nodes"
            );
        }
    }

    // 2b. 单层模型下 steering_wind_en_m_s 显式为 None，且小于气候格距的请求标为 sub_grid_interpolated。
    let c1_climate = snapshot(surface, ClimateModelProfile::C1SingleLayerV1);
    let c1_inputs = SiteClimatologyInputs {
        surface,
        climate: &c1_climate,
        surface_water: &water,
        elevation_m: &elevation,
        climate_face_resolution: FACE_RESOLUTION,
    };
    let mut c1_source = source();
    c1_source.climate_profile = ClimateModelProfile::C1SingleLayerV1;
    let small_region = SiteRegion::new(midlatitude_anchor(surface), 0.0, 1.0, 8_192.0).unwrap();
    let v3_c1 = sample_site_climatology_grid(&c1_inputs, &small_region, c1_source, 2, 2).unwrap();
    let c1_grid = v3_c1
        .spatial_grid
        .as_ref()
        .expect("v3 single-layer contains spatial_grid");
    assert!(c1_grid.sub_grid_interpolated);
    for node in &c1_grid.nodes {
        for month in &node.months {
            assert!(
                month.steering_wind_en_m_s.is_none(),
                "single-layer climate must report steering_wind_en_m_s = None"
            );
        }
    }

    // 3. 反例：nx < 2 或 nz < 2 显式报错。
    assert_eq!(
        sample_site_climatology_grid(&uniform_inputs, &region, source(), 1, 3).unwrap_err(),
        SiteClimatologyError::InvalidGridDimensions { nx: 1, nz: 3 }
    );
    assert_eq!(
        sample_site_climatology_grid(&uniform_inputs, &region, source(), 3, 0).unwrap_err(),
        SiteClimatologyError::InvalidGridDimensions { nx: 3, nz: 0 }
    );

    // 4. 空间梯度场：纬度越高越冷（南暖北冷，+Z 朝南 → Z 增大升温），经度越东越干（+X 朝东 → X 增大降水降）。
    let count = surface.cells().len();
    let mut temp_vals = Vec::with_capacity(count);
    let mut precip_vals = Vec::with_capacity(count);
    for cell in surface.cells() {
        let (lat, lon) = latitude_longitude_radians(cell.centroid);
        let t = (30.0 - 40.0 * lat.to_degrees() / 90.0) as f32;
        let p = (10.0 - 8.0 * ((lon.to_degrees() - 20.0) / 30.0).clamp(0.0, 1.0)) as f32;
        temp_vals.push([t; 12]);
        precip_vals.push([p; 12]);
    }
    let gradient_fields = GlobalCirculationFields::new_c2(
        local_vectors(surface, [1.0, 0.0]),
        local_vectors(surface, [1.0, 2.0]),
        exact_shear(
            &local_vectors(surface, [1.0, 2.0]),
            &local_vectors(surface, [1.0, 0.0]),
        ),
        local_vectors(surface, [0.0, 0.0]),
        MonthlyScalarField::from_values(temp_vals).unwrap(),
        scalar(count, 15.0),
        vec![0.1; count],
        scalar(count, 240.0),
        scalar(count, 240.0),
        scalar(count, 8.0),
        scalar(count, 900.0),
        scalar(count, 0.008),
        scalar(count, 0.0),
        MonthlyScalarField::from_values(precip_vals).unwrap(),
        scalar(count, 0.5),
        scalar(count, 0.0),
        scalar(count, 0.0),
        scalar(count, 0.0),
        scalar(count, 0.0),
        scalar(count, 4.0),
    )
    .unwrap();
    let grad_checkpoint = ClimateCheckpoint::new(
        NaturalQualityProfile::Draft,
        ClimateModelProfile::C2LayeredV1,
        ProductionIntegratorId::SplitExplicitRk3V1,
        *CubedSphereGrid::new(FACE_RESOLUTION, surface.radius().get())
            .unwrap()
            .fingerprint(),
        [2; 32],
        global_circulation_model_fingerprint(ClimateModelProfile::C2LayeredV1),
        [3; 32],
        ClimateQuantizationId::DeterministicF64V1,
        24,
        gradient_fields.fingerprint(),
    )
    .unwrap();
    let grad_snapshot = GlobalCirculationSnapshot::new(
        GLOBAL_CIRCULATION_SCHEMA_V2,
        SurfaceRef::for_spherical(surface),
        ClimateLayerLayout::for_profile(ClimateModelProfile::C2LayeredV1),
        ProductionIntegratorId::SplitExplicitRk3V1,
        ClimateCapabilitySet::for_profile(ClimateModelProfile::C2LayeredV1),
        grad_checkpoint,
        ClimateSolveReport::new(
            2,
            24,
            192,
            0,
            1.0,
            1.0e-5,
            0.41,
            expected_global_circulation_dense_state_bytes(
                NaturalQualityProfile::Draft,
                ClimateModelProfile::C2LayeredV1,
                count as u32,
            )
            .unwrap(),
        )
        .unwrap(),
        ClimateBudgetReport::new(1.0e-10, 2.0e-10, 3.0e-10, 4.0e-9, 5.0e-10).unwrap(),
        ClimateRemapReport::new(1.0e-13, 2.0e-13, 3.0e-13, 4.0e-13, 5.0e-8, 100, 100).unwrap(),
        gradient_fields,
    )
    .unwrap();
    let grad_inputs = SiteClimatologyInputs {
        surface,
        climate: &grad_snapshot,
        surface_water: &water,
        elevation_m: &elevation,
        climate_face_resolution: FACE_RESOLUTION,
    };
    let grad_region = SiteRegion::new(midlatitude_anchor(surface), 0.0, 60.0, 8_192.0).unwrap();
    let grad_export =
        sample_site_climatology_grid(&grad_inputs, &grad_region, source(), 5, 5).unwrap();
    let g = grad_export.spatial_grid.as_ref().unwrap();
    assert_eq!(g.nodes.len(), 25);
    // 沿中间列 ix = 2，从北 (iz=0, z=-8192) 到南 (iz=4, z=+8192)，气温严格单调上升。
    let ns_temps: Vec<f64> = (0..5)
        .map(|iz| g.nodes[iz * 5 + 2].months[0].air_temperature_c)
        .collect();
    for pair in ns_temps.windows(2) {
        assert!(
            pair[1] > pair[0] + 0.1,
            "expected warmer southward: {ns_temps:?}"
        );
    }
    // 沿中间行 iz = 2，从西 (ix=0, x=-8192) 到东 (ix=4, x=+8192)，降水严格单调下降。
    let we_precips: Vec<f64> = (0..5)
        .map(|ix| g.nodes[2 * 5 + ix].months[0].precipitation_mm_day)
        .collect();
    for pair in we_precips.windows(2) {
        assert!(
            pair[1] < pair[0] - 0.05,
            "expected drier eastward: {we_precips:?}"
        );
    }
}

/// 契约（V4 修订 R4）：验证蒸散、Priestley–Taylor PET、ASR/OLR、静态反照率、
/// 仅海洋格加权的沿海 SST 与表层洋流（绝不被陆地假值污染）、季风反转 `|u_Jul - u_Jan|`，
/// 以及内陆 / 沿海 / 纯海洋三种场景下的柯本与潜在植被带摘要（单站点与空间网格同源）。
#[test]
fn v4_export_captures_energy_coastal_ocean_monsoon_and_biome_summaries() {
    let surface = surface();
    let water = surface_water(surface);
    let elevation = elevation(surface);
    let count = surface.cells().len();

    // 1 月东风 (+4, 0)，7 月西风 (-6, 0) → 季风反转幅度精确为 10 m/s。
    let near_wind = MonthlyVector3Field::from_values(
        surface
            .cells()
            .iter()
            .map(|cell| {
                let (east, _north) = canonical_east_north_basis(cell.centroid);
                std::array::from_fn(|m| {
                    let u_e = if m == 6 { -6.0 } else { 4.0 };
                    std::array::from_fn(|axis| (u_e * east[axis]) as f32)
                })
            })
            .collect(),
    )
    .unwrap();
    let upper_wind = local_vectors(surface, [2.0, 1.0]);
    let shear = exact_shear(&upper_wind, &near_wind);

    // 海洋格 SST = 22°C、洋流 [0.5, 0]；陆地格填合法区间内截然不同的 -2°C 与 [3, 3] 以证伪非海洋掩码泄漏。
    let mut sst_vals = Vec::with_capacity(count);
    let mut curr_vals = Vec::with_capacity(count);
    for (idx, cell) in surface.cells().iter().enumerate() {
        let (east, north) = canonical_east_north_basis(cell.centroid);
        if water.get(idx) == Some(SurfaceWaterKind::Ocean) {
            sst_vals.push([22.0_f32; 12]);
            let vec = std::array::from_fn(|axis| (0.5 * east[axis]) as f32);
            curr_vals.push([vec; 12]);
        } else {
            sst_vals.push([-2.0_f32; 12]);
            let vec = std::array::from_fn(|axis| (3.0 * east[axis] + 3.0 * north[axis]) as f32);
            curr_vals.push([vec; 12]);
        }
    }

    let fields = GlobalCirculationFields::new_c2(
        near_wind,
        upper_wind,
        shear,
        MonthlyVector3Field::from_values(curr_vals).unwrap(),
        scalar(count, 26.0),
        MonthlyScalarField::from_values(sst_vals).unwrap(),
        vec![0.22; count],
        scalar(count, 280.0),
        scalar(count, 255.0),
        scalar(count, 10.0),
        scalar(count, 900.0),
        scalar(count, 0.016),
        scalar(count, 1.8),
        scalar(count, 8.0),
        scalar(count, 0.5),
        scalar(count, 0.0),
        scalar(count, 0.0),
        scalar(count, 0.0),
        scalar(count, 0.0),
        scalar(count, 4.0),
    )
    .unwrap();
    let checkpoint = ClimateCheckpoint::new(
        NaturalQualityProfile::Draft,
        ClimateModelProfile::C2LayeredV1,
        ProductionIntegratorId::SplitExplicitRk3V1,
        *CubedSphereGrid::new(FACE_RESOLUTION, surface.radius().get())
            .unwrap()
            .fingerprint(),
        [2; 32],
        global_circulation_model_fingerprint(ClimateModelProfile::C2LayeredV1),
        [3; 32],
        ClimateQuantizationId::DeterministicF64V1,
        24,
        fields.fingerprint(),
    )
    .unwrap();
    let climate = GlobalCirculationSnapshot::new(
        GLOBAL_CIRCULATION_SCHEMA_V2,
        SurfaceRef::for_spherical(surface),
        ClimateLayerLayout::for_profile(ClimateModelProfile::C2LayeredV1),
        ProductionIntegratorId::SplitExplicitRk3V1,
        ClimateCapabilitySet::for_profile(ClimateModelProfile::C2LayeredV1),
        checkpoint,
        ClimateSolveReport::new(
            2,
            24,
            192,
            0,
            1.0,
            1.0e-5,
            0.41,
            expected_global_circulation_dense_state_bytes(
                NaturalQualityProfile::Draft,
                ClimateModelProfile::C2LayeredV1,
                count as u32,
            )
            .unwrap(),
        )
        .unwrap(),
        ClimateBudgetReport::new(1.0e-10, 2.0e-10, 3.0e-10, 4.0e-9, 5.0e-10).unwrap(),
        ClimateRemapReport::new(1.0e-13, 2.0e-13, 3.0e-13, 4.0e-13, 5.0e-8, 100, 100).unwrap(),
        fields,
    )
    .unwrap();
    let inputs = SiteClimatologyInputs {
        surface,
        climate: &climate,
        surface_water: &water,
        elevation_m: &elevation,
        climate_face_resolution: FACE_RESOLUTION,
    };
    let expected_pet = priestley_taylor_pet_mm_day(26.0, 280.0);

    // A. 20°S 海岸线锚点：足迹同时跨干陆与海洋。
    let coastal_target = sekai::world::spatial::UnitVector3::new(
        (-20.0_f64).to_radians().cos(),
        0.0,
        (-20.0_f64).to_radians().sin(),
    )
    .unwrap();
    let coastal_anchor = surface
        .cells()
        .iter()
        .min_by(|a, b| {
            central_angle(a.centroid, coastal_target)
                .total_cmp(&central_angle(b.centroid, coastal_target))
        })
        .unwrap()
        .id;
    let coastal_region = SiteRegion::new(coastal_anchor, 0.0, 60.0, 8_192.0).unwrap();
    let coastal_grid =
        sample_site_climatology_grid(&inputs, &coastal_region, source(), 3, 3).unwrap();

    assert_eq!(coastal_grid.schema_version, SITE_CLIMATOLOGY_SCHEMA_VERSION);
    assert_eq!(
        coastal_grid.availability(SiteCapabilityId::CoastalOcean),
        SiteAvailability::Available
    );
    assert!((coastal_grid.region.surface_albedo - 0.22).abs() < 1.0e-6);
    assert_eq!(coastal_grid.climate_summary.koppen_geiger_key, "af");
    assert_eq!(
        coastal_grid.climate_summary.potential_vegetation_key,
        Some("tropical_rain_forest")
    );
    assert!(
        !coastal_grid
            .climate_summary
            .potential_vegetation_extrapolated
    );
    assert!(
        (coastal_grid.climate_summary.monsoon_wind_reversal_m_s - 10.0).abs() < 0.2,
        "reversal={}",
        coastal_grid.climate_summary.monsoon_wind_reversal_m_s
    );
    for month in &coastal_grid.months {
        assert!((month.evaporation_mm_day - 1.8).abs() < 1.0e-5);
        assert!((month.potential_evapotranspiration_mm_day - expected_pet).abs() < 1.0e-6);
        assert!((month.absorbed_shortwave_w_m2 - 280.0).abs() < 1.0e-5);
        assert!((month.outgoing_longwave_w_m2 - 255.0).abs() < 1.0e-5);
        // 严格仅海洋格加权：绝不被陆地格的 -50°C 与 [9, 9] m/s 污染。
        assert!(
            (month.sea_surface_temperature_c.unwrap() - 22.0).abs() < 1.0e-5,
            "coastal SST leaked land value: {:?}",
            month.sea_surface_temperature_c
        );
        let curr = month.surface_ocean_current_en_m_s.unwrap();
        assert!(
            (curr[0] - 0.5).abs() < 0.05 && curr[1].abs() < 0.05,
            "coastal current leaked land value: {curr:?}"
        );
    }

    // 跨海岸 3x3 空间网格：北排 (iz=0) 纯陆地无海洋，南排 (iz=2) 含海洋格并保持准确 SST。
    let grid = coastal_grid.spatial_grid.as_ref().unwrap();
    let north_node = &grid.nodes[1]; // ix=1, iz=0
    let south_node = &grid.nodes[2 * 3 + 1]; // ix=1, iz=2
    assert!((north_node.surface_albedo - 0.22).abs() < 1.0e-6);
    assert!((south_node.surface_albedo - 0.22).abs() < 1.0e-6);
    assert!(
        north_node.ocean_fraction < south_node.ocean_fraction,
        "expected more ocean southward: north={} south={}",
        north_node.ocean_fraction,
        south_node.ocean_fraction
    );
    assert!(south_node.ocean_fraction > 0.5);
    for month in &south_node.months {
        assert!((month.evaporation_mm_day - 1.8).abs() < 1.0e-5);
        assert!((month.potential_evapotranspiration_mm_day - expected_pet).abs() < 1.0e-6);
        assert!((month.absorbed_shortwave_w_m2 - 280.0).abs() < 1.0e-5);
        assert!((month.outgoing_longwave_w_m2 - 255.0).abs() < 1.0e-5);
        assert!((month.sea_surface_temperature_c.unwrap() - 22.0).abs() < 1.0e-5);
        let curr = month.surface_ocean_current_en_m_s.unwrap();
        assert!((curr[0] - 0.5).abs() < 0.05 && curr[1].abs() < 0.05);
    }

    // B. 60°S 纯海洋锚点：柯本为 ocean，潜在陆地植被为 None。
    let ocean_target = sekai::world::spatial::UnitVector3::new(
        (-60.0_f64).to_radians().cos(),
        0.0,
        (-60.0_f64).to_radians().sin(),
    )
    .unwrap();
    let ocean_anchor = surface
        .cells()
        .iter()
        .min_by(|a, b| {
            central_angle(a.centroid, ocean_target)
                .total_cmp(&central_angle(b.centroid, ocean_target))
        })
        .unwrap()
        .id;
    let ocean_region = SiteRegion::new(ocean_anchor, 0.0, 1.0, 8_192.0).unwrap();
    let ocean_site = sample_site_climatology(&inputs, &ocean_region, source()).unwrap();
    assert_eq!(ocean_site.region.land_fraction, 0.0);
    assert_eq!(ocean_site.climate_summary.koppen_geiger_key, "ocean");
    assert_eq!(ocean_site.climate_summary.potential_vegetation_key, None);
    assert!(!ocean_site.climate_summary.potential_vegetation_extrapolated);
    assert_eq!(
        ocean_site.availability(SiteCapabilityId::CoastalOcean),
        SiteAvailability::Available
    );
    assert!((ocean_site.months[0].sea_surface_temperature_c.unwrap() - 22.0).abs() < 1.0e-5);
}

mod support;

/// Spec §9.0 Stage 0 measurement on the ordinary Draft/seed-42 corpus member
/// (Release, offline): P4 spacing, sampled-cell counts across every dry-land
/// anchor for the Qinglan mapping, and the recommended anchors. Prints only;
/// numbers are recorded in the spec, not pinned here.
#[test]
#[ignore = "Release-only offline Stage 0 measurement"]
fn stage0_measures_draft_footprints_and_recommendations() {
    let fixture = support::causal_formation::causal_formation_fixture();
    let bundle = fixture.artifact.bundle();
    let formation = bundle.surface_formation();
    let inputs = SiteClimatologyInputs {
        surface: &fixture.surface,
        climate: bundle.climate(),
        surface_water: formation.hydrology().surface_water(),
        elevation_m: formation.terrain_fields().current_elevation_m(),
        climate_face_resolution: NaturalQualityProfile::Draft.climate_face_resolution(),
    };
    println!(
        "P4 spacing: {:.1} km",
        climate_grid_spacing_m(6_371_000.0, inputs.climate_face_resolution) / 1_000.0
    );
    let template = SiteRegion::new(CellId::from_raw(0), 0.0, 1.0, 8_192.0).unwrap();
    let mut counts = Vec::new();
    let mut source_template = source();
    source_template.climate_profile = bundle.climate().profile();
    for cell in fixture.surface.cells() {
        if inputs.surface_water.get(cell.id.raw() as usize) != Some(SurfaceWaterKind::DryLand) {
            continue;
        }
        let site = sample_site_climatology(
            &inputs,
            &template.with_anchor(cell.id),
            source_template.clone(),
        )
        .unwrap();
        counts.push(site.region.cell_count);
    }
    counts.sort_unstable();
    println!(
        "dry-land anchors {}: cells min {} p10 {} median {} p90 {} max {}",
        counts.len(),
        counts[0],
        counts[counts.len() / 10],
        counts[counts.len() / 2],
        counts[counts.len() * 9 / 10],
        counts[counts.len() - 1]
    );
    let started = std::time::Instant::now();
    let candidates = recommend_site_anchors(&inputs, &template).unwrap();
    println!(
        "recommendation: {} candidates in {:.2} s",
        candidates.len(),
        started.elapsed().as_secs_f64()
    );
    for candidate in &candidates {
        let site = sample_site_climatology(
            &inputs,
            &template.with_anchor(candidate.cell),
            source_template.clone(),
        )
        .unwrap();
        let january = &site.months[0];
        let july = &site.months[6];
        println!(
            "cell {} at {:+.1}, {:+.1}: relief {:.0} m, coast {:.0} km, cells {}, \
             T jan/jul {:.1}/{:.1} C, P jan/jul {:.2}/{:.2} mm/d, bearing jan {:.0}, eady jan {:?}",
            candidate.cell.raw(),
            site.region.anchor_lat_deg,
            site.region.anchor_lon_deg,
            candidate.assessment.footprint_relief_m,
            candidate.assessment.coast_distance_m.unwrap_or(f64::NAN) / 1_000.0,
            site.region.cell_count,
            january.air_temperature_c,
            july.air_temperature_c,
            january.precipitation_mm_day,
            july.precipitation_mm_day,
            january.steering_flow_toward_bearing_deg,
            january.eady_growth_rate_per_day,
        );
    }
}
