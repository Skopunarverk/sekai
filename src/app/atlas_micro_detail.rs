//! Unresolved terrain texture on the display bed of the sealed Atlas snapshot.

use civ_atlas_terrain::LocatedSurfaceSample;
use noise::{NoiseFn, Perlin};

use crate::world::natural::{atlas_terrain::source_corners, AtlasTerrainSnapshot};
use crate::world::spatial::dot;

const LAMBDA_START_M: f64 = 8_000.0;
const LAMBDA_LAKE_START_M: f64 = 20_000.0;
const DEEP_OCEAN_M: f64 = -500.0;

pub(super) struct AtlasMicroDetail {
    relief: Vec<f64>,
    noise: Perlin,
    radius_m: f64,
}

impl AtlasMicroDetail {
    pub(super) fn new(snapshot: &AtlasTerrainSnapshot, spacing_m: f64) -> Self {
        let terrain = snapshot.fine_terrain().coarse_terrain();
        let beds = terrain.bed_elevation_m();
        let neighbors = terrain.site_neighbors();
        let relief = terrain
            .site_neighbor_offsets()
            .windows(2)
            .zip(beds)
            .map(|(span, &bed)| {
                let (lo, hi) = neighbors[span[0]..span[1]]
                    .iter()
                    .fold((bed, bed), |(lo, hi), &n| {
                        (lo.min(beds[n]), hi.max(beds[n]))
                    });
                f64::from(hi - lo) / spacing_m * terrain.params().rugged
            })
            .collect();
        Self {
            relief,
            noise: Perlin::new(terrain.params().seed),
            radius_m: snapshot.surface().radius().get(),
        }
    }

    pub(super) fn display_bed_elevation_m(
        &self,
        snapshot: &AtlasTerrainSnapshot,
        direction: [f64; 3],
        located: &LocatedSurfaceSample,
        leaf_edge_m: f64,
        (marine, lake): (bool, Option<f64>),
    ) -> f64 {
        let macro_bed = located.bed_elevation_m;
        let ocean = marine && macro_bed < 0.0;
        let nyquist_m = 2.0 * leaf_edge_m;
        if nyquist_m >= LAMBDA_LAKE_START_M
            || (nyquist_m >= LAMBDA_START_M && (ocean || snapshot.lakes().is_empty()))
        {
            return macro_bed;
        }
        let sites = source_corners(snapshot.fine_terrain(), located.source_face);
        let relief = dot(sites.map(|site| self.relief[site]), located.weights);
        // Adjacent dry-side points share the shore texture where the source chart
        // touches a lake site. Only the connected candidate can supply water.
        let mut nearest = lake.map(|level| (level, 1.0));
        let mut node_weight: f64 = 0.0;
        for (site, weight) in sites.into_iter().zip(located.weights) {
            if let Some(id) = snapshot.cell_lake_id(site) {
                let level = snapshot.lakes()[id].surface_elevation_m();
                if lake.is_none() && nearest.is_none_or(|(_, best)| weight > best) {
                    nearest = Some((level, weight));
                }
                if lake.is_none_or(|surface| surface == level) {
                    node_weight = node_weight.max(weight);
                }
            }
        }
        macro_bed
            + (1.0 - node_weight)
                * self.displacement(
                    direction,
                    leaf_edge_m,
                    relief,
                    macro_bed,
                    if ocean { None } else { nearest },
                )
    }

    fn displacement(
        &self,
        direction: [f64; 3],
        leaf_edge_m: f64,
        relief: f64,
        bed: f64,
        lake: Option<(f64, f64)>,
    ) -> f64 {
        let nyquist_m = 2.0 * leaf_edge_m;
        let rugged = smoothstep(relief / 0.05);
        let hurst = 0.82 + rugged * (0.65 - 0.82);
        let coast = 1.0 - smoothstep(bed.abs() / -DEEP_OCEAN_M);
        let (lake_shore, lake_interior) = lake.map_or((0.0, 0.0), |(level, support)| {
            let band_m = LAMBDA_LAKE_START_M * (0.005 + relief);
            let depth = (level - bed) / band_m;
            (
                support * (1.0 - smoothstep(depth.abs())),
                support * smoothstep(depth),
            )
        });
        if nyquist_m >= LAMBDA_START_M && lake_shore == 0.0 {
            return 0.0;
        }

        // Musgrave's locally varying spectral slope and ridged basis. The two
        // spatial phases of the same ridge function cancel its DC component.
        let abyssal = 1.0 - 0.95 * smoothstep(bed / DEEP_OCEAN_M);
        let slope = (0.002 + relief.min(0.05)) * abyssal;
        let land_gain = 1.0 - lake_shore - lake_interior;
        let octave_gain = (-hurst).exp2();
        let mut sum = 0.0;
        for (start, gain, shore) in [
            (LAMBDA_START_M, land_gain, coast),
            (LAMBDA_LAKE_START_M, lake_shore, lake_shore),
        ] {
            if gain <= 0.0 || start <= nyquist_m {
                continue;
            }
            let mut warp = [0.0; 3];
            if shore > 0.0 {
                let p = direction.map(|component| component * self.radius_m / start);
                let vector = [p, [p[1], p[2], p[0]], [p[2], p[0], p[1]]].map(|p| self.noise.get(p));
                let radial = dot(vector, direction);
                // Tangent-plane shift by a fraction of one wavelength.
                // Its absolute distance halves with each successive octave.
                warp = std::array::from_fn(|i| 0.125 * shore * (vector[i] - radial * direction[i]));
            }
            let mut wavelength = start;
            let mut amplitude = start * slope * gain;
            let mut ridge_weight = 1.0;
            while wavelength > nyquist_m {
                let frequency = self.radius_m / wavelength;
                let p: [f64; 3] = std::array::from_fn(|i| direction[i] * frequency + warp[i]);
                let n = self.noise.get(p);
                let ridge = |value: f64| (1.0 - value.abs()).powi(2);
                let primary_ridge = ridge(n);
                let detail = n + rugged
                    * ridge_weight
                    * (primary_ridge - ridge(self.noise.get(p.map(|v| v + 1.0))));
                ridge_weight = (2.0 * primary_ridge).min(1.0);
                sum += amplitude * smoothstep(wavelength / nyquist_m - 1.0) * detail;
                wavelength *= 0.5;
                amplitude *= octave_gain;
            }
        }
        sum
    }
}

fn smoothstep(value: f64) -> f64 {
    let t = value.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spectrum_respects_land_cutoff_and_restores_lake_shore() {
        let detail = AtlasMicroDetail {
            relief: vec![],
            noise: Perlin::new(7),
            radius_m: 6_371_000.0,
        };
        let direction = [0.6, 0.8, 0.0];
        let land = |edge| detail.displacement(direction, edge, 0.02, 150.0, None);
        assert_eq!(land(LAMBDA_START_M / 2.0), 0.0);
        assert!(land(500.0).is_finite() && land(500.0) != 0.0);
        assert_ne!(land(500.0), land(50.0));
        let lake = |bed| detail.displacement(direction, 5000.0, 0.02, bed, Some((150.0, 1.0)));
        assert_ne!(lake(150.0), 0.0);
        assert_eq!(lake(-1000.0), 0.0);
    }
}
