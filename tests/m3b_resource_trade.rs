//! Integration tests for M3b mineral-settlement catchment, mining spurs, polity resource
//! ownership, and Wilson (1967) / Brandes (2001) multimodal commodity trade flow
//! (`docs/superpowers/specs/2026-12-06-m3b-mineral-resource-trade-design.md`).

use std::time::Instant;

use sekai::engine::BuildCancellation;
use sekai::generators::human::{
    CivilizationGenerator, HabitatGenerator, ResourceTradeGenerator, SettlementRouteGenerator,
};
use sekai::generators::natural::{
    generate_atlas_minerals_preview, AtlasMetallogenicEnvironment, AtlasTerrainGenerator,
    AtlasTerrainRequest,
};
use sekai::world::human::{HumanGeographyMode, RESOURCE_TRADE_CONSERVATION_REL_TOL};
use sekai::world::natural::{MineralCatalogSpec, MineralPreset, NaturalQualityProfile};

#[test]
fn m3b_seed42_resource_trade_conserves_supply_routes_spurs_and_reacts_to_catalog_edits() {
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

    let env = AtlasMetallogenicEnvironment::build(atlas.snapshot());
    let catalog = MineralCatalogSpec::from_preset(MineralPreset::FantasyWorld);
    let minerals = generate_atlas_minerals_preview(atlas.snapshot(), &env, &catalog, 42)
        .expect("fantasy minerals");

    let t0 = Instant::now();
    let trade_a =
        ResourceTradeGenerator::generate(atlas.snapshot(), &habitat, &civ, &sr, &minerals)
            .expect("M3b resource trade A");
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let trade_b =
        ResourceTradeGenerator::generate(atlas.snapshot(), &habitat, &civ, &sr, &minerals)
            .expect("M3b resource trade B");

    // 1. Determinism & fingerprint integrity.
    assert_eq!(
        trade_a, trade_b,
        "M3b snapshot must be bit-for-bit deterministic"
    );
    trade_a.validate().expect("M3b snapshot validates cleanly");

    // 2. Wilson (1967) production-constrained supply conservation & global export == import balance.
    assert!(
        trade_a.conservation_residual() <= RESOURCE_TRADE_CONSERVATION_REL_TOL,
        "conservation residual {:.3e} exceeded tol",
        trade_a.conservation_residual()
    );
    let sum_export: f64 = trade_a
        .settlement_profiles()
        .iter()
        .map(|p| f64::from(p.export_flow))
        .sum();
    let sum_import: f64 = trade_a
        .settlement_profiles()
        .iter()
        .map(|p| f64::from(p.import_flow))
        .sum();
    assert!(
        sum_export > 100.0,
        "expected substantial resource export flow"
    );
    let balance_err = (sum_export - sum_import).abs() / sum_export.max(1.0);
    assert!(
        balance_err < 1e-3,
        "global export ({sum_export:.2}) and import ({sum_import:.2}) must match"
    );

    // 3. Deposit attachment & overland mining spur topology integrity.
    assert_eq!(trade_a.attachments().len(), minerals.deposits().len());
    let attached_count = trade_a
        .attachments()
        .iter()
        .filter(|a| a.host_settlement.is_some())
        .count();
    assert!(
        attached_count >= minerals.deposits().len() / 3,
        "expected >= 1/3 deposits attached to reachable settlements (got {attached_count}/{})",
        minerals.deposits().len()
    );
    assert!(
        !trade_a.mining_spurs().is_empty(),
        "expected overland mining spurs connecting off-city deposits"
    );
    let surface = atlas.snapshot().surface();
    for spur in trade_a.mining_spurs() {
        let dep = &minerals.deposits()[spur.deposit_index];
        let host = sr
            .settlement(spur.host_settlement)
            .expect("host settlement exists");
        assert_eq!(spur.cells.first().copied(), Some(dep.cell));
        assert_eq!(spur.cells.last().copied(), Some(host.cell));
        assert_eq!(spur.edges.len() + 1, spur.cells.len());
        for (pair, &eid) in spur.cells.windows(2).zip(&spur.edges) {
            let e = surface.edge(eid).expect("spur edge exists");
            assert!(
                (e.cells[0] == pair[0] && e.cells[1] == pair[1])
                    || (e.cells[0] == pair[1] && e.cells[1] == pair[0]),
                "spur edge must connect consecutive cells"
            );
        }
    }

    // 4. Cross-border trade, strategic corridors, polity ownership & chokepoints.
    assert!(
        trade_a.cross_border_trade_flow() > 0.0
            && trade_a.cross_border_trade_flow() < trade_a.total_trade_flow(),
        "expected both domestic and cross-border resource trade"
    );
    assert!(
        trade_a.strategic_corridor_count() >= 5,
        "expected strategic trade corridors promoted"
    );
    assert!(
        !trade_a.chokepoints().is_empty(),
        "expected strategic pass/port chokepoints identified"
    );
    let polities_with_minerals = trade_a
        .polity_profiles()
        .iter()
        .filter(|p| p.deposit_count > 0)
        .count();
    assert!(
        polities_with_minerals >= 3,
        "expected multiple polities owning mineral deposits"
    );

    eprintln!(
        "[M3b seed42] deposits={} attached={} spurs={} total_flow={:.0} intl_flow={:.0} ({:.1}%) corridors={} chokepoints={} polities_with_ore={} residual={:.2e} time={:.2}ms",
        minerals.deposits().len(),
        attached_count,
        trade_a.mining_spurs().len(),
        trade_a.total_trade_flow(),
        trade_a.cross_border_trade_flow(),
        100.0 * trade_a.cross_border_trade_flow() / trade_a.total_trade_flow().max(1.0),
        trade_a.strategic_corridor_count(),
        trade_a.chokepoints().len(),
        polities_with_minerals,
        trade_a.conservation_residual(),
        elapsed_ms
    );

    // 5. Live catalog reactivity: disabling species 0 eliminates its spurs and attachments.
    let mut edited = catalog.clone();
    edited.species[0].enabled = false;
    let edited_minerals =
        generate_atlas_minerals_preview(atlas.snapshot(), &env, &edited, 42).expect("edited");
    let trade_edited =
        ResourceTradeGenerator::generate(atlas.snapshot(), &habitat, &civ, &sr, &edited_minerals)
            .expect("edited trade");
    assert_ne!(
        trade_a.fingerprint(),
        trade_edited.fingerprint(),
        "disabling a mineral species must update the M3b trade fingerprint"
    );
    assert!(
        trade_edited
            .mining_spurs()
            .iter()
            .all(|s| s.species_index != 0),
        "disabled species must have zero active mining spurs"
    );
}
