//! Turns measured DC power (CPU + GPU) into an estimate of wall power:
//!
//!   dc   = measured + other          (other = parts with no sensor)
//!   wall = dc / psu_efficiency(dc)   (80 Plus curve for the PSU's tier and size)
//!   wall = a + b * wall              (calibration against a real wall reading)

use crate::config::Config;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Psu {
    pub watts: f64,
    /// Efficiency at 20 %, 50 % and 100 % load (115 V 80 Plus points).
    pub points: [f64; 3],
    pub tier: &'static str,
}

impl Psu {
    pub fn new(watts: f64, tier: &str) -> Psu {
        let (t, points): (&'static str, [f64; 3]) = match tier.to_ascii_lowercase().as_str() {
            "none" | "plain" => ("none", [0.75, 0.78, 0.75]),
            "white" | "standard" | "80plus" => ("white", [0.80, 0.80, 0.80]),
            "bronze" => ("bronze", [0.82, 0.85, 0.82]),
            "silver" => ("silver", [0.85, 0.88, 0.85]),
            "platinum" => ("platinum", [0.90, 0.92, 0.89]),
            "titanium" => ("titanium", [0.92, 0.94, 0.90]),
            _ => ("gold", [0.87, 0.90, 0.87]),
        };
        Psu { watts: watts.clamp(150.0, 3000.0), points, tier: t }
    }

    /// Efficiency at a DC load. Below 20 % load efficiency falls off quickly,
    /// which matters for idle desktops on big supplies.
    pub fn efficiency(&self, dc: f64) -> f64 {
        let [e20, e50, e100] = self.points;
        let curve = [
            (0.0, e20 - 0.30),
            (0.02, e20 - 0.17),
            (0.05, e20 - 0.09),
            (0.10, e20 - 0.035),
            (0.20, e20),
            (0.50, e50),
            (1.00, e100),
            (1.20, e100 - 0.02),
        ];
        let x = (dc / self.watts).max(0.0);
        if x >= curve[curve.len() - 1].0 {
            return curve[curve.len() - 1].1;
        }
        for w in curve.windows(2) {
            let ((x0, y0), (x1, y1)) = (w[0], w[1]);
            if x <= x1 {
                return y0 + (y1 - y0) * (x - x0) / (x1 - x0);
            }
        }
        e100
    }
}

/// Averages of (model wall watts, real wall watts) in 10 W buckets.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Calibration {
    pub bins: Vec<Bin>,
    pub a: f64,
    pub b: f64,
    pub rms_pct: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bin {
    pub model: f64,
    pub real: f64,
    pub n: f64,
}

impl Calibration {
    pub fn identity() -> Calibration {
        Calibration { bins: Vec::new(), a: 0.0, b: 1.0, rms_pct: 0.0 }
    }

    pub fn is_calibrated(&self) -> bool {
        !self.bins.is_empty()
    }

    pub fn apply(&self, model_wall: f64) -> f64 {
        (self.a + self.b * model_wall).max(0.0)
    }

    pub fn add(&mut self, model: f64, real: f64) {
        if !(model > 1.0 && real > 1.0 && model.is_finite() && real.is_finite()) {
            return;
        }
        let key = (model / 10.0).round();
        if let Some(b) = self.bins.iter_mut().find(|b| (b.model / 10.0).round() == key) {
            // Running mean, with older data slowly fading so changes in the
            // setup (new fans, new drive) are picked up.
            let n = b.n.min(30.0);
            b.model = (b.model * n + model) / (n + 1.0);
            b.real = (b.real * n + real) / (n + 1.0);
            b.n = n + 1.0;
        } else {
            self.bins.push(Bin { model, real, n: 1.0 });
            self.bins.sort_by(|x, y| x.model.total_cmp(&y.model));
        }
        self.fit();
    }

    pub fn fit(&mut self) {
        self.a = 0.0;
        self.b = 1.0;
        self.rms_pct = 0.0;
        if self.bins.is_empty() {
            return;
        }
        let w = |b: &Bin| b.n.min(20.0);
        let sw: f64 = self.bins.iter().map(w).sum();
        let mx = self.bins.iter().map(|b| w(b) * b.model).sum::<f64>() / sw;
        let my = self.bins.iter().map(|b| w(b) * b.real).sum::<f64>() / sw;
        let lo = self.bins.first().unwrap().model;
        let hi = self.bins.last().unwrap().model;
        if hi - lo >= 40.0 {
            let sxx: f64 = self.bins.iter().map(|b| w(b) * (b.model - mx).powi(2)).sum();
            let sxy: f64 = self.bins.iter().map(|b| w(b) * (b.model - mx) * (b.real - my)).sum();
            self.b = (sxy / sxx).clamp(0.5, 2.0);
            self.a = my - self.b * mx;
        } else {
            // Not enough spread for a slope: only correct the offset.
            self.a = my - mx;
        }
        let err: f64 = self
            .bins
            .iter()
            .map(|b| w(b) * ((self.apply(b.model) - b.real) / b.real).powi(2))
            .sum::<f64>();
        self.rms_pct = (err / sw).sqrt() * 100.0;
    }

    pub fn load(cfg: &Config) -> Calibration {
        Calibration::parse(cfg.get("cal_bins").unwrap_or(""))
    }

    pub fn parse(text: &str) -> Calibration {
        let mut c = Calibration::identity();
        if let Some(s) = Some(text).filter(|t| !t.is_empty()) {
            for part in s.split(';') {
                let v: Vec<f64> = part.split(':').filter_map(|x| x.parse().ok()).collect();
                if v.len() == 3 && v[0] > 0.0 && v[1] > 0.0 && v[2] > 0.0 {
                    c.bins.push(Bin { model: v[0], real: v[1], n: v[2] });
                }
            }
            c.bins.sort_by(|x, y| x.model.total_cmp(&y.model));
        }
        c.fit();
        c
    }

    pub fn to_text(&self) -> String {
        let s: Vec<String> = self.bins.iter().map(|b| format!("{:.1}:{:.1}:{:.0}", b.model, b.real, b.n)).collect();
        s.join(";")
    }

    pub fn store(&self, cfg: &mut Config) {
        if self.bins.is_empty() {
            cfg.remove("cal_bins");
        } else {
            cfg.set("cal_bins", &self.to_text());
        }
    }
}

#[derive(Clone, Debug)]
pub struct Model {
    pub psu: Psu,
    pub psu_is_default: bool,
    pub other: f64,
    pub other_why: String,
    pub cal: Calibration,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Breakdown {
    pub cpu: f64,
    pub gpu: f64,
    pub other: f64,
    pub loss: f64,
    /// Model wall watts before calibration.
    pub raw_wall: f64,
    pub wall: f64,
}

impl Model {
    /// `measured_dc` is CPU + GPU, or the PSU's own DC reading when `psu_dc` is set.
    pub fn wall(&self, cpu: f64, gpu: f64, psu_dc: Option<f64>) -> Breakdown {
        let (dc, other) = match psu_dc {
            Some(d) => (d, (d - cpu - gpu).max(0.0)),
            None => (cpu + gpu + self.other, self.other),
        };
        let raw = dc / self.psu.efficiency(dc);
        let wall = self.cal.apply(raw);
        Breakdown { cpu, gpu, other, loss: (wall - cpu - gpu - other).max(0.0), raw_wall: raw, wall }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gold_curve_points() {
        let p = Psu::new(1000.0, "gold");
        assert!((p.efficiency(200.0) - 0.87).abs() < 1e-9);
        assert!((p.efficiency(500.0) - 0.90).abs() < 1e-9);
        assert!(p.efficiency(60.0) < 0.80 && p.efficiency(60.0) > 0.70);
        assert!(p.efficiency(5000.0) > 0.8);
    }

    #[test]
    fn calibration_offset_then_slope() {
        let mut c = Calibration::identity();
        c.add(100.0, 110.0);
        assert!((c.apply(100.0) - 110.0).abs() < 1e-9);
        assert!((c.b - 1.0).abs() < 1e-9);
        c.add(300.0, 340.0);
        assert!((c.apply(100.0) - 110.0).abs() < 1e-6);
        assert!((c.apply(300.0) - 340.0).abs() < 1e-6);
        assert!(c.rms_pct < 0.01);
    }

    #[test]
    fn calibration_round_trips_through_config() {
        let mut c = Calibration::identity();
        c.add(120.0, 130.0);
        c.add(400.0, 450.0);
        let mut cfg = Config::load(std::path::Path::new("/nonexistent/x"));
        c.store(&mut cfg);
        let d = Calibration::load(&cfg);
        assert!((d.apply(250.0) - c.apply(250.0)).abs() < 0.5);
    }

    #[test]
    fn same_bucket_averages() {
        let mut c = Calibration::identity();
        c.add(101.0, 110.0);
        c.add(99.0, 112.0);
        assert_eq!(c.bins.len(), 1);
        assert!((c.bins[0].real - 111.0).abs() < 1e-9);
    }

    #[test]
    fn breakdown_adds_up() {
        let m = Model { psu: Psu::new(1000.0, "gold"), psu_is_default: false, other: 40.0, other_why: String::new(), cal: Calibration::identity() };
        let b = m.wall(80.0, 220.0, None);
        assert!((b.cpu + b.gpu + b.other + b.loss - b.wall).abs() < 1e-9);
        assert!((b.wall - 340.0 / m.psu.efficiency(340.0)).abs() < 1e-9);
    }
}
