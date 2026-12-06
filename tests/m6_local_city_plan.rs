//! Integration tests for M6 on-demand local terrain-adaptive city plans on real Sekai worlds
//! (`docs/superpowers/specs/2026-12-05-m6-local-city-plan-design.md`).

use std::time::Instant;

use sekai::engine::BuildCancellation;
use sekai::generators::human::{
    extract_city_boundary_conditions, generate_local_city_plan, CivilizationGenerator,
    HabitatGenerator, SettlementRouteGenerator, ToponymyGenerator,
};
use sekai::generators::natural::{AtlasTerrainGenerator, AtlasTerrainRequest};
use sekai::world::human::{
    CityBuildingZone, CityFeatureTag, CityLandmarkKind, CitySurfaceKind, CultureArchetype,
    HumanGeographyMode, LocalCityPlan, CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG,
};
use sekai::world::natural::NaturalQualityProfile;

#[test]
fn m6_real_seed42_settlements_generate_valid_terrain_adaptive_city_plans() {
    let mut req = AtlasTerrainRequest::default();
    req.author.seed = 42;
    req.quality = NaturalQualityProfile::Draft;
    let cancel = BuildCancellation::new();

    let atlas = AtlasTerrainGenerator::generate(&req, &cancel).expect("atlas seed 42");
    let habitat = HabitatGenerator::generate(atlas.snapshot(), &cancel).expect("habitat");
    let civ = CivilizationGenerator::generate(
        atlas.snapshot(),
        &habitat,
        HumanGeographyMode::Civilization,
        42,
        &cancel,
    )
    .expect("civilization");
    let sr = SettlementRouteGenerator::generate(atlas.snapshot(), &habitat, &civ, 42, &cancel)
        .expect("settlement routes");
    let names =
        ToponymyGenerator::generate(atlas.snapshot(), &civ, &sr, 42, &cancel).expect("toponymy");

    // Pick 4 distinct real settlements showcasing diverse Sekai geography & cultures:
    // 1. Coastal/riverine Capital (or largest capital)
    // 2. Natural-harbor Sea Port (or sea+river port)
    // 3. Mountain-pass fortress town
    // 4. Nomadic camp or inland river town
    let settlements = sr.settlements();
    let mut picks = Vec::new();

    if let Some(s) = settlements
        .iter()
        .find(|s| s.is_capital && s.port_kind.is_port())
        .or_else(|| settlements.iter().find(|s| s.is_capital))
    {
        picks.push(("国都示例", s.id));
    }
    if let Some(s) = settlements
        .iter()
        .find(|s| {
            s.port_kind.has_sea() && s.is_natural_harbor && !picks.iter().any(|p| p.1 == s.id)
        })
        .or_else(|| {
            settlements
                .iter()
                .find(|s| s.port_kind.has_sea() && !picks.iter().any(|p| p.1 == s.id))
        })
    {
        picks.push(("良港示例", s.id));
    }
    if let Some(s) = settlements
        .iter()
        .find(|s| s.is_pass_town && !picks.iter().any(|p| p.1 == s.id))
    {
        picks.push(("关隘示例", s.id));
    }
    if let Some(s) = settlements
        .iter()
        .find(|s| {
            !s.is_capital
                && !s.is_pass_town
                && !s.port_kind.is_port()
                && s.culture_id
                    .and_then(|cid| civ.culture(cid))
                    .is_some_and(|c| c.archetype == CultureArchetype::Woodland)
                && !picks.iter().any(|p| p.1 == s.id)
        })
        .or_else(|| {
            settlements.iter().find(|s| {
                !s.is_capital
                    && !s.is_pass_town
                    && !s.port_kind.is_port()
                    && s.culture_id
                        .and_then(|cid| civ.culture(cid))
                        .is_some_and(|c| c.archetype == CultureArchetype::Nomadic)
                    && !picks.iter().any(|p| p.1 == s.id)
            })
        })
        .or_else(|| {
            settlements.iter().find(|s| {
                !s.is_capital && !s.port_kind.is_port() && !picks.iter().any(|p| p.1 == s.id)
            })
        })
    {
        picks.push(("有机商镇", s.id));
    }

    assert!(
        picks.len() >= 3,
        "seed 42 world must yield at least 3 diverse settlements"
    );

    let mut exported = Vec::new();
    for (slot_label, sid) in picks {
        let t0 = Instant::now();
        let boundary = extract_city_boundary_conditions(
            atlas.snapshot(),
            &habitat,
            &civ,
            &sr,
            &names,
            sid,
            None,
        )
        .expect("extract truth-layer-T boundary conditions");
        let plan = generate_local_city_plan(&boundary).expect("generate valid local city plan");
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

        // Re-verify determinism on first city.
        if exported.is_empty() {
            let plan2 = generate_local_city_plan(&boundary).expect("deterministic repeat");
            assert_eq!(
                plan, plan2,
                "local city plan must be bit-for-bit deterministic"
            );
        }

        eprintln!(
            "[M6 seed42] [{slot_label}] {} ({}) morph={} cell={} elev={:.0}m tags={:?} roads={} bridges={} walls={} gates={} piers={} buildings={} parks={} landmarks={} time={:.1}ms",
            boundary.name_zh,
            boundary.name_latin,
            boundary.morphology.label_zh(),
            boundary.cell.raw(),
            boundary.base_elevation_m,
            boundary
                .tags
                .iter()
                .map(|t| t.label_zh())
                .collect::<Vec<_>>(),
            plan.roads.len(),
            plan.bridges.len(),
            plan.wall_chains.len(),
            plan.gates.len(),
            plan.piers.len(),
            plan.buildings.len(),
            plan.parks.len(),
            plan.landmarks.len(),
            elapsed_ms
        );

        // Strict terrain invariants on every placed building.
        assert!(
            !plan.buildings.is_empty(),
            "{} must place buildings",
            boundary.name_zh
        );
        assert!(
            boundary.sampled_grid_elev_m.is_some(),
            "{} must sample Sekai fine bed",
            boundary.name_zh
        );
        for b in &plan.buildings {
            let idx = plan.grid_index_at(b.center.x_m, b.center.y_m);
            assert_eq!(plan.surface[idx], CitySurfaceKind::DryLand);
            assert!(plan.slope_deg[idx] <= CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG);
        }
        if boundary.has_tag(CityFeatureTag::NomadicCamp) {
            assert!(plan.wall_chains.is_empty());
            assert!(plan
                .buildings
                .iter()
                .all(|b| b.zone == CityBuildingZone::NomadTent));
        }

        // Verify same-source hover readout on plaza landmark if present.
        if let Some(plaza) = plan
            .landmarks
            .iter()
            .find(|l| l.kind == CityLandmarkKind::Plaza)
        {
            let r = plan.sample_point(plaza.center.x_m, plaza.center.y_m);
            assert_eq!(r.surface, CitySurfaceKind::DryLand);
            assert_eq!(r.zone_label_zh, "中心集市");
        }

        if std::env::var_os("SEKAI_M6_EXPORT_JSON").is_some() {
            exported.push(pack_plan_json(slot_label, elapsed_ms, &plan));
        }
    }

    if let Ok(out_path) = std::env::var("SEKAI_M6_EXPORT_JSON") {
        let json = serde_json::to_string(&exported).expect("serialize preview JSON");
        std::fs::write(&out_path, json).expect("write preview JSON");
        eprintln!(
            "[M6 seed42] exported {} plans to {}",
            exported.len(),
            out_path
        );
    }
}

fn pack_plan_json(slot_label: &str, elapsed_ms: f64, plan: &LocalCityPlan) -> serde_json::Value {
    let min_e = plan
        .elevation_m
        .iter()
        .copied()
        .fold(f32::INFINITY, f32::min);
    let max_e = plan
        .elevation_m
        .iter()
        .copied()
        .fold(f32::NEG_INFINITY, f32::max);
    let span_e = (max_e - min_e).max(1.0);
    // Compact rounded arrays keep preview HTML well under the 512 KB inline visual limit.
    let elev_q: Vec<u16> = plan
        .elevation_m
        .iter()
        .map(|&e| (((e - min_e) / span_e).clamp(0.0, 1.0) * 1000.0).round() as u16)
        .collect();
    let slope_q: Vec<u8> = plan
        .slope_deg
        .iter()
        .map(|&s| (s * 4.0).clamp(0.0, 255.0).round() as u8)
        .collect();
    let surf_q: Vec<u8> = plan.surface.iter().map(|&s| s as u8).collect();
    let ud_q: Vec<u8> = plan
        .urban_dist_m
        .iter()
        .map(|&d| ((d / (plan.wall_radius_m * 1.6)).clamp(0.0, 1.0) * 200.0).round() as u8)
        .collect();

    let r1 = |v: f32| (v * 10.0).round() / 10.0;
    let r2 = |v: f32| (v * 100.0).round() / 100.0;

    serde_json::json!({
        "slot": slot_label,
        "ms": (elapsed_ms * 10.0).round() / 10.0,
        "morph": plan.boundary.morphology.label_zh(),
        "name_zh": plan.boundary.name_zh,
        "name_latin": plan.boundary.name_latin,
        "cell": plan.boundary.cell.raw(),
        "polity": plan.boundary.polity_label,
        "culture": plan.boundary.culture_archetype.map(|c| c.label_zh()),
        "tags": plan.boundary.tags.iter().map(|t| t.label_zh()).collect::<Vec<_>>(),
        "base_elev": r1(plan.boundary.base_elevation_m),
        "gw": plan.grid_width,
        "gh": plan.grid_height,
        "world_w": r1(plan.boundary.window_width_m),
        "world_h": r1(plan.boundary.window_height_m),
        "wall_r": r1(plan.wall_radius_m),
        "min_e": r1(min_e),
        "max_e": r1(max_e),
        "elev_q": elev_q,
        "slope_q": slope_q,
        "surf_q": surf_q,
        "ud_q": ud_q,
        "roads": plan.roads.iter().map(|r| serde_json::json!({
            "k": r.kind as u8,
            "lbl": r.entry_label,
            "pts": r.points.iter().map(|p| [r1(p.x_m), r1(p.y_m)]).collect::<Vec<_>>()
        })).collect::<Vec<_>>(),
        "bridges": plan.bridges.iter().map(|b|
            b.points.iter().map(|p| [r1(p.x_m), r1(p.y_m)]).collect::<Vec<_>>()
        ).collect::<Vec<_>>(),
        "walls": plan.wall_chains.iter().map(|w| serde_json::json!({
            "pts": w.points.iter().map(|p| [r1(p.x_m), r1(p.y_m)]).collect::<Vec<_>>(),
            "wf": w.waterfront_flags.iter().map(|&f| u8::from(f)).collect::<Vec<_>>(),
            "tw": w.towers.iter().map(|p| [r1(p.x_m), r1(p.y_m)]).collect::<Vec<_>>()
        })).collect::<Vec<_>>(),
        "gates": plan.gates.iter().map(|g| [r1(g.position.x_m), r1(g.position.y_m), r2(g.angle_rad)]).collect::<Vec<_>>(),
        "landmarks": plan.landmarks.iter().map(|l| serde_json::json!({
            "k": l.kind as u8,
            "poly": l.polygon.iter().map(|p| [r1(p.x_m), r1(p.y_m)]).collect::<Vec<_>>(),
            "parts": l.parts.iter().map(|part| part.iter().map(|p| [r1(p.x_m), r1(p.y_m)]).collect::<Vec<_>>()).collect::<Vec<_>>(),
            "c": [r1(l.center.x_m), r1(l.center.y_m)],
            "a": r2(l.angle_rad),
            "r": r1(l.radius_m)
        })).collect::<Vec<_>>(),
        "parks": plan.parks.iter().map(|pk| serde_json::json!({
            "beds": pk.beds.iter().map(|bed| bed.iter().map(|p| [r1(p.x_m), r1(p.y_m)]).collect::<Vec<_>>()).collect::<Vec<_>>(),
            "trees": pk.trees.iter().map(|(c, rad)| [r1(c.x_m), r1(c.y_m), r1(*rad)]).collect::<Vec<_>>()
        })).collect::<Vec<_>>(),
        "piers": plan.piers.iter().map(|p| [r1(p.base.x_m), r1(p.base.y_m), r2(p.angle_rad), r1(p.length_m)]).collect::<Vec<_>>(),
        "buildings": plan.buildings.iter().map(|b| serde_json::json!({
            "p": b.footprint.iter().map(|p| [r1(p.x_m), r1(p.y_m)]).collect::<Vec<_>>(),
            "z": b.zone as u8,
            "t": r2(b.tone),
            "cid": b.compound_id
        })).collect::<Vec<_>>(),
        "farms": plan.farms.iter().map(|f| serde_json::json!({
            "p": f.polygon.iter().map(|p| [r1(p.x_m), r1(p.y_m)]).collect::<Vec<_>>(),
            "a": r2(f.angle_rad),
            "s": r2(f.shade)
        })).collect::<Vec<_>>(),
        "tensors": plan.tensor_samples.iter().step_by(2).map(|t| [r1(t.position.x_m), r1(t.position.y_m), r2(t.angle_rad)]).collect::<Vec<_>>()
    })
}
