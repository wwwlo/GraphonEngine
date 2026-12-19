//! Atlas-domain metrics only. RGB is straight; colour outside the reference cutout is not scored.
#[derive(Clone, Copy, Debug, Default)]
pub struct Error {
    pub n: u64,
    pub s: f64,
    pub s2: f64,
    pub max: f64,
}
impl Error {
    fn push(&mut self, d: f64) {
        self.n += 1;
        self.s += d.abs();
        self.s2 += d * d;
        self.max = self.max.max(d.abs());
    }
    fn merge(&mut self, b: Self) {
        self.n += b.n;
        self.s += b.s;
        self.s2 += b.s2;
        self.max = self.max.max(b.max);
    }
    fn mae(self) -> f64 {
        self.s / self.n as f64
    }
    fn rmse(self) -> f64 {
        (self.s2 / self.n as f64).sqrt()
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Color {
    pub g: Error,
    pub rb: Error,
    pub rgb: Error,
}
impl Color {
    fn push(&mut self, r: f64, g: f64, b: f64) {
        self.g.push(g);
        self.rb.push(r);
        self.rb.push(b);
        self.rgb.push(r);
        self.rgb.push(g);
        self.rgb.push(b);
    }
    fn merge(&mut self, b: Self) {
        self.g.merge(b.g);
        self.rb.merge(b.rb);
        self.rgb.merge(b.rgb);
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Score {
    pub pixels: u64,
    pub pass: u64,
    pub fp: u64,
    pub fn_: u64,
    pub vis: Color,
    pub interior: Color,
    pub edge: Color,
    pub alpha: Error,
}
impl Score {
    pub fn merge(&mut self, b: Self) {
        self.pixels += b.pixels;
        self.pass += b.pass;
        self.fp += b.fp;
        self.fn_ += b.fn_;
        self.vis.merge(b.vis);
        self.interior.merge(b.interior);
        self.edge.merge(b.edge);
        self.alpha.merge(b.alpha);
    }
    pub const COLUMNS:&'static str="pixels,ref_pass,test_pass,fn,fp,ref_coverage_pct,test_coverage_pct,delta_coverage_pp,mismatch_pct,visible_g_mae,visible_g_rmse,visible_g_max,visible_rb_rmse,visible_rgb_rmse,interior_n,interior_g_rmse,interior_rb_rmse,interior_rgb_rmse,edge_n,edge_g_rmse,alpha_mae,alpha_rmse,alpha_max,delta_covered_rel_pct,fn_rel_to_ref_pass_pct,fp_rel_to_ref_pass_pct";
    pub fn values(&self) -> String {
        let test = self.pass - self.fn_ + self.fp;
        let pct = 100.0 / self.pixels as f64;
        let fields = [
            self.pixels.to_string(),
            self.pass.to_string(),
            test.to_string(),
            self.fn_.to_string(),
            self.fp.to_string(),
            f(self.pass as f64 * pct),
            f(test as f64 * pct),
            f((self.fp as f64 - self.fn_ as f64) * pct),
            f((self.fp + self.fn_) as f64 * pct),
            f(self.vis.g.mae()),
            f(self.vis.g.rmse()),
            if self.vis.g.n > 0 {
                f(self.vis.g.max)
            } else {
                String::new()
            },
            f(self.vis.rb.rmse()),
            f(self.vis.rgb.rmse()),
            self.interior.g.n.to_string(),
            f(self.interior.g.rmse()),
            f(self.interior.rb.rmse()),
            f(self.interior.rgb.rmse()),
            self.edge.g.n.to_string(),
            f(self.edge.g.rmse()),
            f(self.alpha.mae()),
            f(self.alpha.rmse()),
            f(self.alpha.max),
            f((self.fp as f64 - self.fn_ as f64) * 100.0 / self.pass as f64),
            f(self.fn_ as f64 * 100.0 / self.pass as f64),
            f(self.fp as f64 * 100.0 / self.pass as f64),
        ];
        fields.join(",")
    }
}
fn f(value: f64) -> String {
    if value.is_finite() {
        format!("{value:.9}")
    } else {
        String::new()
    }
}
pub fn measure(
    size: (u32, u32),
    reference: (&[u8], &[f32]),
    decoded: (&[u8], &[f32]),
    cutoff: f32,
) -> Result<Score, String> {
    let (w, h) = (size.0 as usize, size.1 as usize);
    let n = w
        .checked_mul(h)
        .filter(|n| *n > 0)
        .ok_or("invalid mip size")?;
    let bytes = n.checked_mul(4).ok_or("invalid byte length")?;
    let (src, sg) = reference;
    let (dst, dg) = decoded;
    if src.len() != bytes
        || dst.len() != bytes
        || sg.len() != n
        || dg.len() != n
        || !(0.0..=1.0).contains(&cutoff)
    {
        return Err("invalid mip plane lengths or cutoff".into());
    }
    let lut: [f64; 256] = std::array::from_fn(|i| {
        let v = i as f64 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    let visible = |p: usize| src[4 * p + 3] as f32 / 255.0 >= cutoff;
    let mut m = Score {
        pixels: n as u64,
        ..Default::default()
    };
    for p in 0..n {
        if !sg[p].is_finite() || !dg[p].is_finite() {
            return Err(format!("non-finite green at texel {p}"));
        }
        let i = 4 * p;
        let v = visible(p);
        let d = dst[i + 3] as f32 / 255.0 >= cutoff;
        m.pass += v as u64;
        m.fn_ += (v && !d) as u64;
        m.fp += (!v && d) as u64;
        m.alpha
            .push((dst[i + 3] as f64 - src[i + 3] as f64) / 255.0);
        if !v {
            continue;
        }
        let delta = |k: usize| lut[dst[i + k] as usize] - lut[src[i + k] as usize];
        let (r, g, b) = (delta(0), dg[p] as f64 - sg[p] as f64, delta(2));
        m.vis.push(r, g, b);
        let x = p % w;
        let y = p / w;
        if (x == 0 || visible(p - 1))
            && (x + 1 == w || visible(p + 1))
            && (y == 0 || visible(p - w))
            && (y + 1 == h || visible(p + w))
        {
            m.interior.push(r, g, b);
        } else {
            m.edge.push(r, g, b);
        }
    }
    Ok(m)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mask_denominators_clamped_border_false_positive_and_false_negative() {
        let mut a = [0u8; 20];
        let mut b = [0u8; 20];
        for (i, (x, y)) in [(63, 64), (64, 63), (255, 255), (255, 255), (0, 0)]
            .into_iter()
            .enumerate()
        {
            a[i * 4 + 3] = x;
            b[i * 4 + 3] = y;
        }
        let m = measure((5, 1), (&a, &[0.; 5]), (&b, &[0., 0., 0.5, 0., 0.]), 0.25).unwrap();
        assert_eq!(
            (
                m.pixels,
                m.pass,
                m.fp,
                m.fn_,
                m.vis.g.n,
                m.edge.g.n,
                m.interior.g.n
            ),
            (5, 3, 1, 1, 3, 2, 1)
        );
        assert_eq!(m.interior.g.rmse(), 0.5);
        assert!((m.vis.g.rmse() - (0.25f64 / 3.).sqrt()).abs() < 1e-12);
        assert!(m
            .values()
            .starts_with("5,3,3,1,1,60.000000000,60.000000000,0.000000000,40.000000000,"));
    }
    #[test]
    fn empty_visible_is_undefined_not_perfect() {
        let m = measure((1, 1), (&[0; 4], &[0.]), (&[255, 255, 255, 0], &[1.]), 0.25).unwrap();
        assert_eq!(m.pass, 0);
        assert_eq!(m.values().split(',').nth(10), Some(""));
        assert_eq!(m.alpha.rmse(), 0.);
    }
    #[test]
    fn linear_channels_and_pooled_mse_not_mean_of_mip_rmses() {
        let a = [0, 0, 0, 255];
        let b = [255, 0, 255, 255];
        let mut m = measure((1, 1), (&a, &[0.]), (&b, &[0.]), 0.25).unwrap();
        assert_eq!(m.vis.rb.rmse(), 1.);
        m.merge(measure((1, 1), (&a, &[0.]), (&a, &[0.]), 0.25).unwrap());
        assert!((m.vis.rgb.rmse() - (1.0f64 / 3.).sqrt()).abs() < 1e-12);
    }
}
