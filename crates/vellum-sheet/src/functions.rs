//! Extended Excel-compatible function library for `vellum-sheet`.
//!
//! Covers Math & Trig, Statistical, Financial, Logical & Info, Text,
//! Date & Time, and Lookup / Dynamic Array functions.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{CellCoord, CellValue, Workbook, days_from_ymd, ymd_from_days};

/// Epoch offset converting Unix days (1970-01-01 = 0) to Excel serial days
/// (1899-12-30 = 0, matching Excel's 1900 date system for dates >= 1900-03-01).
const EXCEL_EPOCH_OFFSET: i64 = 25_569;

static RNG_STATE: AtomicU64 = AtomicU64::new(0);

fn next_rand_f64() -> f64 {
    let mut s = RNG_STATE.load(Ordering::Relaxed);
    if s == 0 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        s = nanos ^ 0xA076_1D64_78BD_642F;
        if s == 0 {
            s = 0x9E37_79B9_7F4A_7C15;
        }
    }
    // SplitMix64 step
    let mut z = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
    RNG_STATE.store(z, Ordering::Relaxed);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    // Uniform in [0, 1)
    ((z >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
}

/// Evaluates an extended Excel function. Returns `None` if `name` is not
/// handled by this module (allowing the caller to fall through or return `#NAME?`).
pub(crate) fn eval_extended_function(
    wb: &Workbook,
    si: usize,
    cur_pos: Option<(usize, usize)>,
    name: &str,
    args: &[String],
    cache: &mut HashMap<CellCoord, CellValue>,
    visiting: &mut HashSet<CellCoord>,
) -> Option<CellValue> {
    macro_rules! eval_arg {
        ($i:expr) => {
            args.get($i)
                .map(|a| wb.eval_expr_at(si, cur_pos, a, cache, visiting))
        };
    }
    macro_rules! num_opt {
        ($i:expr) => {
            eval_arg!($i).and_then(|v| v.as_f64())
        };
    }
    macro_rules! num_arg {
        ($i:expr, $def:expr) => {
            num_opt!($i).unwrap_or($def)
        };
    }
    macro_rules! str_arg {
        ($i:expr) => {
            eval_arg!($i).map(|v| v.display()).unwrap_or_default()
        };
    }
    macro_rules! unary_math {
        ($f:expr) => {
            match num_opt!(0) {
                Some(n) => {
                    let res = $f(n);
                    if res.is_finite() {
                        CellValue::Number(res)
                    } else {
                        CellValue::Error("#NUM!".into())
                    }
                }
                None => CellValue::Error("#VALUE!".into()),
            }
        };
    }

    let result = match name {
        // -----------------------------------------------------------------
        // Math & Trig
        // -----------------------------------------------------------------
        "SIN" => unary_math!(f64::sin),
        "COS" => unary_math!(f64::cos),
        "TAN" => unary_math!(f64::tan),
        "ASIN" => unary_math!(f64::asin),
        "ACOS" => unary_math!(f64::acos),
        "ATAN" => unary_math!(f64::atan),
        "ATAN2" => {
            // Excel ATAN2(x_num, y_num) -> y.atan2(x)
            let (Some(x), Some(y)) = (num_opt!(0), num_opt!(1)) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            if x == 0.0 && y == 0.0 {
                CellValue::Error("#DIV/0!".into())
            } else {
                CellValue::Number(y.atan2(x))
            }
        }
        "SINH" => unary_math!(f64::sinh),
        "COSH" => unary_math!(f64::cosh),
        "TANH" => unary_math!(f64::tanh),
        "DEGREES" => unary_math!(f64::to_degrees),
        "RADIANS" => unary_math!(f64::to_radians),
        "QUOTIENT" => {
            let (Some(num), Some(den)) = (num_opt!(0), num_opt!(1)) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            if den == 0.0 {
                CellValue::Error("#DIV/0!".into())
            } else {
                CellValue::Number((num / den).trunc())
            }
        }
        "TRUNC" => {
            let Some(num) = num_opt!(0) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let digits = num_arg!(1, 0.0).trunc() as i32;
            let mult = 10f64.powi(digits);
            CellValue::Number((num * mult).trunc() / mult)
        }
        "EVEN" => {
            let Some(n) = num_opt!(0) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let rounded = if n >= 0.0 {
                (n / 2.0).ceil() * 2.0
            } else {
                (n / 2.0).floor() * 2.0
            };
            CellValue::Number(if rounded == 0.0 { 0.0 } else { rounded })
        }
        "ODD" => {
            let Some(n) = num_opt!(0) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            if n == 0.0 {
                CellValue::Number(1.0)
            } else {
                let sign = if n >= 0.0 { 1.0 } else { -1.0 };
                let abs_n = n.abs().ceil();
                let odd = if (abs_n as i64) % 2 == 0 {
                    abs_n + 1.0
                } else {
                    abs_n
                };
                CellValue::Number(sign * odd)
            }
        }
        "FACT" => {
            let Some(n) = num_opt!(0) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            if n < 0.0 || n > 170.0 {
                CellValue::Error("#NUM!".into())
            } else {
                let k = n.trunc() as u64;
                let mut acc = 1.0f64;
                for i in 2..=k {
                    acc *= i as f64;
                }
                CellValue::Number(acc)
            }
        }
        "COMBIN" => {
            let (Some(n_raw), Some(k_raw)) = (num_opt!(0), num_opt!(1)) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let n = n_raw.trunc() as i64;
            let k = k_raw.trunc() as i64;
            if n < 0 || k < 0 || k > n {
                CellValue::Error("#NUM!".into())
            } else {
                let k = k.min(n - k);
                let mut acc = 1.0f64;
                for i in 1..=k {
                    acc = acc * (n - k + i) as f64 / i as f64;
                }
                CellValue::Number(acc.round())
            }
        }
        "PERMUT" => {
            let (Some(n_raw), Some(k_raw)) = (num_opt!(0), num_opt!(1)) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let n = n_raw.trunc() as i64;
            let k = k_raw.trunc() as i64;
            if n < 0 || k < 0 || k > n {
                CellValue::Error("#NUM!".into())
            } else {
                let mut acc = 1.0f64;
                for i in 0..k {
                    acc *= (n - i) as f64;
                }
                CellValue::Number(acc)
            }
        }
        "GCD" => {
            let nums = wb.collect_numbers(si, args, cache, visiting);
            if nums.is_empty() {
                return Some(CellValue::Number(0.0));
            }
            if nums.iter().any(|&x| x < 0.0) {
                return Some(CellValue::Error("#NUM!".into()));
            }
            let mut g = nums[0].trunc() as u64;
            for &x in &nums[1..] {
                g = gcd_u64(g, x.trunc() as u64);
            }
            CellValue::Number(g as f64)
        }
        "LCM" => {
            let nums = wb.collect_numbers(si, args, cache, visiting);
            if nums.is_empty() {
                return Some(CellValue::Number(0.0));
            }
            if nums.iter().any(|&x| x < 0.0) {
                return Some(CellValue::Error("#NUM!".into()));
            }
            let mut l = nums[0].trunc() as u64;
            for &x in &nums[1..] {
                let v = x.trunc() as u64;
                if l == 0 || v == 0 {
                    l = 0;
                    break;
                }
                let g = gcd_u64(l, v);
                l = (l / g).saturating_mul(v);
            }
            CellValue::Number(l as f64)
        }
        "MROUND" => {
            let (Some(num), Some(mult)) = (num_opt!(0), num_opt!(1)) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            if mult == 0.0 {
                CellValue::Number(0.0)
            } else if (num > 0.0 && mult < 0.0) || (num < 0.0 && mult > 0.0) {
                CellValue::Error("#NUM!".into())
            } else {
                CellValue::Number((num / mult).round() * mult)
            }
        }
        "SUMSQ" => {
            let nums = wb.collect_numbers(si, args, cache, visiting);
            CellValue::Number(nums.iter().map(|x| x * x).sum())
        }
        "RAND" => CellValue::Number(next_rand_f64()),
        "RANDBETWEEN" => {
            let (Some(lo_raw), Some(hi_raw)) = (num_opt!(0), num_opt!(1)) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let lo = lo_raw.ceil() as i64;
            let hi = hi_raw.floor() as i64;
            if lo > hi {
                CellValue::Error("#NUM!".into())
            } else {
                let span = (hi - lo + 1) as f64;
                let pick = lo + (next_rand_f64() * span).floor() as i64;
                CellValue::Number(pick.min(hi) as f64)
            }
        }

        // -----------------------------------------------------------------
        // Statistical
        // -----------------------------------------------------------------
        "MODE" | "MODE.SNGL" => {
            let nums = wb.collect_numbers(si, args, cache, visiting);
            if nums.is_empty() {
                return Some(CellValue::Error("#N/A".into()));
            }
            let mut counts: Vec<(f64, usize)> = Vec::new();
            for n in nums {
                if let Some(entry) = counts.iter_mut().find(|(v, _)| (*v - n).abs() < 1e-12) {
                    entry.1 += 1;
                } else {
                    counts.push((n, 1));
                }
            }
            let best = counts.into_iter().max_by_key(|&(_, c)| c);
            match best {
                Some((v, c)) if c > 1 => CellValue::Number(v),
                _ => CellValue::Error("#N/A".into()),
            }
        }
        "STDEV.S" => sample_stdev(&wb.collect_numbers(si, args, cache, visiting)),
        "STDEV.P" | "STDEVP" => pop_stdev(&wb.collect_numbers(si, args, cache, visiting)),
        "VAR.S" => sample_var(&wb.collect_numbers(si, args, cache, visiting)),
        "VAR.P" | "VARP" => pop_var(&wb.collect_numbers(si, args, cache, visiting)),
        "PERCENTILE" | "PERCENTILE.INC" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let mut nums = wb.collect_numbers(si, &args[0..1], cache, visiting);
            let Some(k) = num_opt!(1) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            if nums.is_empty() || !(0.0..=1.0).contains(&k) {
                return Some(CellValue::Error("#NUM!".into()));
            }
            nums.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            CellValue::Number(percentile_inc(&nums, k))
        }
        "QUARTILE" | "QUARTILE.INC" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let mut nums = wb.collect_numbers(si, &args[0..1], cache, visiting);
            let Some(q_raw) = num_opt!(1) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let q = q_raw.trunc() as i32;
            if nums.is_empty() || !(0..=4).contains(&q) {
                return Some(CellValue::Error("#NUM!".into()));
            }
            nums.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            CellValue::Number(percentile_inc(&nums, q as f64 * 0.25))
        }
        "RANK" | "RANK.EQ" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let Some(val) = num_opt!(0) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let nums = wb.collect_numbers(si, &args[1..2], cache, visiting);
            let ascending = num_arg!(2, 0.0) != 0.0;
            if !nums.iter().any(|&x| (x - val).abs() < 1e-12) {
                return Some(CellValue::Error("#N/A".into()));
            }
            let ahead = if ascending {
                nums.iter().filter(|&&x| x < val - 1e-12).count()
            } else {
                nums.iter().filter(|&&x| x > val + 1e-12).count()
            };
            CellValue::Number((ahead + 1) as f64)
        }
        "LARGE" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let mut nums = wb.collect_numbers(si, &args[0..1], cache, visiting);
            let Some(k_raw) = num_opt!(1) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let k = k_raw.trunc() as isize;
            if k < 1 || (k as usize) > nums.len() {
                return Some(CellValue::Error("#NUM!".into()));
            }
            nums.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
            CellValue::Number(nums[(k - 1) as usize])
        }
        "SMALL" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let mut nums = wb.collect_numbers(si, &args[0..1], cache, visiting);
            let Some(k_raw) = num_opt!(1) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let k = k_raw.trunc() as isize;
            if k < 1 || (k as usize) > nums.len() {
                return Some(CellValue::Error("#NUM!".into()));
            }
            nums.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            CellValue::Number(nums[(k - 1) as usize])
        }
        "CORREL" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let (xs, ys) = collect_paired_numbers(wb, si, &args[0], &args[1], cache, visiting);
            match pearson_correl(&xs, &ys) {
                Some(r) => CellValue::Number(r),
                None => CellValue::Error("#DIV/0!".into()),
            }
        }
        "SLOPE" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            // Excel SLOPE(known_y's, known_x's)
            let (ys, xs) = collect_paired_numbers(wb, si, &args[0], &args[1], cache, visiting);
            match linear_regression(&xs, &ys) {
                Some((slope, _)) => CellValue::Number(slope),
                None => CellValue::Error("#DIV/0!".into()),
            }
        }
        "INTERCEPT" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            // Excel INTERCEPT(known_y's, known_x's)
            let (ys, xs) = collect_paired_numbers(wb, si, &args[0], &args[1], cache, visiting);
            match linear_regression(&xs, &ys) {
                Some((_, intercept)) => CellValue::Number(intercept),
                None => CellValue::Error("#DIV/0!".into()),
            }
        }
        "RSQ" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let (ys, xs) = collect_paired_numbers(wb, si, &args[0], &args[1], cache, visiting);
            match pearson_correl(&xs, &ys) {
                Some(r) => CellValue::Number(r * r),
                None => CellValue::Error("#DIV/0!".into()),
            }
        }
        "FORECAST" | "FORECAST.LINEAR" => {
            if args.len() < 3 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let Some(x) = num_opt!(0) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let (ys, xs) = collect_paired_numbers(wb, si, &args[1], &args[2], cache, visiting);
            match linear_regression(&xs, &ys) {
                Some((slope, intercept)) => CellValue::Number(intercept + slope * x),
                None => CellValue::Error("#DIV/0!".into()),
            }
        }
        "AVEDEV" => {
            let nums = wb.collect_numbers(si, args, cache, visiting);
            if nums.is_empty() {
                return Some(CellValue::Error("#NUM!".into()));
            }
            let mean = nums.iter().sum::<f64>() / nums.len() as f64;
            let avg_dev = nums.iter().map(|x| (x - mean).abs()).sum::<f64>() / nums.len() as f64;
            CellValue::Number(avg_dev)
        }
        "GEOMEAN" => {
            let nums = wb.collect_numbers(si, args, cache, visiting);
            if nums.is_empty() || nums.iter().any(|&x| x <= 0.0) {
                return Some(CellValue::Error("#NUM!".into()));
            }
            let mean_ln = nums.iter().map(|x| x.ln()).sum::<f64>() / nums.len() as f64;
            CellValue::Number(mean_ln.exp())
        }
        "HARMEAN" => {
            let nums = wb.collect_numbers(si, args, cache, visiting);
            if nums.is_empty() || nums.iter().any(|&x| x <= 0.0) {
                return Some(CellValue::Error("#NUM!".into()));
            }
            let inv_sum: f64 = nums.iter().map(|x| 1.0 / x).sum();
            CellValue::Number(nums.len() as f64 / inv_sum)
        }

        // -----------------------------------------------------------------
        // Financial
        // -----------------------------------------------------------------
        "NPER" => {
            if args.len() < 3 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let rate = num_arg!(0, 0.0);
            let pmt = num_arg!(1, 0.0);
            let pv = num_arg!(2, 0.0);
            let fv = num_arg!(3, 0.0);
            let pmt_type = if num_arg!(4, 0.0) != 0.0 { 1.0 } else { 0.0 };
            if rate == 0.0 {
                if pmt == 0.0 {
                    CellValue::Error("#DIV/0!".into())
                } else {
                    CellValue::Number(-(pv + fv) / pmt)
                }
            } else {
                let z = pmt * (1.0 + rate * pmt_type);
                let num = z - fv * rate;
                let den = z + pv * rate;
                if den == 0.0 || num / den <= 0.0 {
                    CellValue::Error("#NUM!".into())
                } else {
                    CellValue::Number((num / den).ln() / (1.0 + rate).ln())
                }
            }
        }
        "RATE" => {
            if args.len() < 3 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let nper = num_arg!(0, 0.0);
            let pmt = num_arg!(1, 0.0);
            let pv = num_arg!(2, 0.0);
            let fv = num_arg!(3, 0.0);
            let pmt_type = if num_arg!(4, 0.0) != 0.0 { 1.0 } else { 0.0 };
            let guess = num_arg!(5, 0.1);
            match solve_rate(nper, pmt, pv, fv, pmt_type, guess) {
                Some(r) => CellValue::Number(r),
                None => CellValue::Error("#NUM!".into()),
            }
        }
        "IPMT" => {
            if args.len() < 4 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let rate = num_arg!(0, 0.0);
            let per = num_arg!(1, 1.0);
            let nper = num_arg!(2, 1.0);
            let pv = num_arg!(3, 0.0);
            let fv = num_arg!(4, 0.0);
            let pmt_type = if num_arg!(5, 0.0) != 0.0 { 1.0 } else { 0.0 };
            if per < 1.0 || per > nper || nper <= 0.0 {
                return Some(CellValue::Error("#NUM!".into()));
            }
            let pmt = calc_pmt(rate, nper, pv, fv, pmt_type);
            let ipmt = if pmt_type != 0.0 && per == 1.0 {
                0.0
            } else if pmt_type != 0.0 {
                let bal = calc_fv(rate, per - 1.0, pmt, pv, pmt_type) / (1.0 + rate);
                bal * rate
            } else {
                let bal = calc_fv(rate, per - 1.0, pmt, pv, pmt_type);
                bal * rate
            };
            CellValue::Number(ipmt)
        }
        "PPMT" => {
            if args.len() < 4 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let rate = num_arg!(0, 0.0);
            let per = num_arg!(1, 1.0);
            let nper = num_arg!(2, 1.0);
            let pv = num_arg!(3, 0.0);
            let fv = num_arg!(4, 0.0);
            let pmt_type = if num_arg!(5, 0.0) != 0.0 { 1.0 } else { 0.0 };
            if per < 1.0 || per > nper || nper <= 0.0 {
                return Some(CellValue::Error("#NUM!".into()));
            }
            let pmt = calc_pmt(rate, nper, pv, fv, pmt_type);
            let ipmt = if pmt_type != 0.0 && per == 1.0 {
                0.0
            } else if pmt_type != 0.0 {
                let bal = calc_fv(rate, per - 1.0, pmt, pv, pmt_type) / (1.0 + rate);
                bal * rate
            } else {
                let bal = calc_fv(rate, per - 1.0, pmt, pv, pmt_type);
                bal * rate
            };
            CellValue::Number(pmt - ipmt)
        }
        "IRR" => {
            if args.is_empty() {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let flows = wb.collect_numbers(si, &args[0..1], cache, visiting);
            let guess = num_arg!(1, 0.1);
            match solve_irr(&flows, guess) {
                Some(r) => CellValue::Number(r),
                None => CellValue::Error("#NUM!".into()),
            }
        }
        "SLN" => {
            if args.len() < 3 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let cost = num_arg!(0, 0.0);
            let salvage = num_arg!(1, 0.0);
            let life = num_arg!(2, 0.0);
            if life == 0.0 {
                CellValue::Error("#DIV/0!".into())
            } else {
                CellValue::Number((cost - salvage) / life)
            }
        }
        "SYD" => {
            if args.len() < 4 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let cost = num_arg!(0, 0.0);
            let salvage = num_arg!(1, 0.0);
            let life = num_arg!(2, 0.0);
            let per = num_arg!(3, 0.0);
            if life <= 0.0 || per < 1.0 || per > life {
                CellValue::Error("#NUM!".into())
            } else {
                let denom = life * (life + 1.0) / 2.0;
                CellValue::Number((cost - salvage) * (life - per + 1.0) / denom)
            }
        }
        "DDB" => {
            if args.len() < 4 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let cost = num_arg!(0, 0.0);
            let salvage = num_arg!(1, 0.0);
            let life = num_arg!(2, 0.0);
            let period = num_arg!(3, 0.0);
            let factor = num_arg!(4, 2.0);
            if cost < 0.0
                || salvage < 0.0
                || life <= 0.0
                || period <= 0.0
                || factor <= 0.0
                || period > life
            {
                return Some(CellValue::Error("#NUM!".into()));
            }
            let rate = factor / life;
            let mut book = cost;
            let mut dep = 0.0;
            let periods = period.ceil() as usize;
            for _ in 0..periods {
                dep = (book * rate).min((book - salvage).max(0.0));
                book -= dep;
            }
            CellValue::Number(dep)
        }
        "EFFECT" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let nominal = num_arg!(0, 0.0);
            let npery = num_arg!(1, 0.0).trunc();
            if nominal <= 0.0 || npery < 1.0 {
                CellValue::Error("#NUM!".into())
            } else {
                CellValue::Number((1.0 + nominal / npery).powf(npery) - 1.0)
            }
        }
        "NOMINAL" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let effect = num_arg!(0, 0.0);
            let npery = num_arg!(1, 0.0).trunc();
            if effect <= 0.0 || npery < 1.0 {
                CellValue::Error("#NUM!".into())
            } else {
                CellValue::Number(npery * ((1.0 + effect).powf(1.0 / npery) - 1.0))
            }
        }

        // -----------------------------------------------------------------
        // Logical & Info
        // -----------------------------------------------------------------
        "IFS" => {
            if args.len() < 2 || args.len() % 2 != 0 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            for chunk in args.chunks_exact(2) {
                let cond = wb.eval_expr_at(si, cur_pos, &chunk[0], cache, visiting);
                if matches!(cond, CellValue::Error(_)) {
                    return Some(cond);
                }
                if is_truthy(&cond) {
                    return Some(wb.eval_expr_at(si, cur_pos, &chunk[1], cache, visiting));
                }
            }
            CellValue::Error("#N/A".into())
        }
        "SWITCH" => {
            if args.len() < 3 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let target = wb.eval_expr_at(si, cur_pos, &args[0], cache, visiting);
            let rest = &args[1..];
            let pairs = rest.len() / 2;
            for i in 0..pairs {
                let cand = wb.eval_expr_at(si, cur_pos, &rest[i * 2], cache, visiting);
                if values_equal(&target, &cand) {
                    return Some(wb.eval_expr_at(si, cur_pos, &rest[i * 2 + 1], cache, visiting));
                }
            }
            if rest.len() % 2 == 1 {
                wb.eval_expr_at(si, cur_pos, &rest[rest.len() - 1], cache, visiting)
            } else {
                CellValue::Error("#N/A".into())
            }
        }
        "IFNA" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let v = wb.eval_expr_at(si, cur_pos, &args[0], cache, visiting);
            if matches!(&v, CellValue::Error(e) if e == "#N/A") {
                wb.eval_expr_at(si, cur_pos, &args[1], cache, visiting)
            } else {
                v
            }
        }
        "ISLOGICAL" => CellValue::Bool(matches!(eval_arg!(0), Some(CellValue::Bool(_)))),
        "ISERROR" => CellValue::Bool(matches!(eval_arg!(0), Some(CellValue::Error(_)))),
        "ISNA" => CellValue::Bool(matches!(eval_arg!(0), Some(CellValue::Error(e)) if e == "#N/A")),
        "ISERR" => {
            CellValue::Bool(matches!(eval_arg!(0), Some(CellValue::Error(e)) if e != "#N/A"))
        }
        "ISODD" => match eval_arg!(0) {
            Some(CellValue::Number(n)) => CellValue::Bool((n.trunc() as i64).abs() % 2 == 1),
            Some(CellValue::Error(e)) => CellValue::Error(e),
            _ => CellValue::Error("#VALUE!".into()),
        },
        "ISEVEN" => match eval_arg!(0) {
            Some(CellValue::Number(n)) => CellValue::Bool((n.trunc() as i64).abs() % 2 == 0),
            Some(CellValue::Error(e)) => CellValue::Error(e),
            _ => CellValue::Error("#VALUE!".into()),
        },
        "TYPE" => {
            let code = match eval_arg!(0) {
                Some(CellValue::Number(_)) | Some(CellValue::Empty) | None => 1.0,
                Some(CellValue::Text(_)) => 2.0,
                Some(CellValue::Bool(_)) => 4.0,
                Some(CellValue::Error(_)) => 16.0,
            };
            CellValue::Number(code)
        }
        "N" => match eval_arg!(0) {
            Some(CellValue::Number(n)) => CellValue::Number(n),
            Some(CellValue::Bool(b)) => CellValue::Number(if b { 1.0 } else { 0.0 }),
            Some(CellValue::Error(e)) => CellValue::Error(e),
            _ => CellValue::Number(0.0),
        },
        "T" => match eval_arg!(0) {
            Some(CellValue::Text(s)) => CellValue::Text(s),
            Some(CellValue::Error(e)) => CellValue::Error(e),
            _ => CellValue::Text(String::new()),
        },
        "NA" => CellValue::Error("#N/A".into()),

        // -----------------------------------------------------------------
        // Text
        // -----------------------------------------------------------------
        "EXACT" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            CellValue::Bool(str_arg!(0) == str_arg!(1))
        }
        "CHAR" => {
            let Some(code_raw) = num_opt!(0) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let code = code_raw.trunc() as i64;
            if !(1..=255).contains(&code) {
                CellValue::Error("#VALUE!".into())
            } else if let Some(ch) = char::from_u32(code as u32) {
                CellValue::Text(ch.to_string())
            } else {
                CellValue::Error("#VALUE!".into())
            }
        }
        "CODE" => {
            let s = str_arg!(0);
            match s.chars().next() {
                Some(ch) => CellValue::Number((ch as u32) as f64),
                None => CellValue::Error("#VALUE!".into()),
            }
        }
        "UNICHAR" => {
            let Some(code_raw) = num_opt!(0) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let code = code_raw.trunc() as i64;
            if code <= 0 {
                CellValue::Error("#VALUE!".into())
            } else if let Some(ch) = char::from_u32(code as u32) {
                CellValue::Text(ch.to_string())
            } else {
                CellValue::Error("#VALUE!".into())
            }
        }
        "UNICODE" => {
            let s = str_arg!(0);
            match s.chars().next() {
                Some(ch) => CellValue::Number((ch as u32) as f64),
                None => CellValue::Error("#VALUE!".into()),
            }
        }
        "REPT" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let text = str_arg!(0);
            let Some(n_raw) = num_opt!(1) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            if n_raw < 0.0 || n_raw > 32767.0 {
                CellValue::Error("#VALUE!".into())
            } else {
                let n = n_raw.trunc() as usize;
                CellValue::Text(text.repeat(n))
            }
        }
        "CLEAN" => {
            let s = str_arg!(0);
            let cleaned: String = s.chars().filter(|&c| (c as u32) >= 32).collect();
            CellValue::Text(cleaned)
        }
        "SEARCH" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let needle = str_arg!(0).to_lowercase();
            let hay = str_arg!(1).to_lowercase();
            let start_raw = num_arg!(2, 1.0);
            if start_raw < 1.0 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let start_char = start_raw.trunc() as usize - 1;
            let hay_chars: Vec<char> = hay.chars().collect();
            let pat_chars: Vec<char> = needle.chars().collect();
            if start_char > hay_chars.len() {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            match find_wildcard_pos(&hay_chars[start_char..], &pat_chars) {
                Some(rel) => CellValue::Number((start_char + rel + 1) as f64),
                None => CellValue::Error("#VALUE!".into()),
            }
        }
        "REPLACE" => {
            if args.len() < 4 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let old_text: Vec<char> = str_arg!(0).chars().collect();
            let start_raw = num_arg!(1, 0.0);
            let num_chars_raw = num_arg!(2, -1.0);
            let new_text = str_arg!(3);
            if start_raw < 1.0 || num_chars_raw < 0.0 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let start = (start_raw.trunc() as usize - 1).min(old_text.len());
            let end = (start + num_chars_raw.trunc() as usize).min(old_text.len());
            let mut out = String::new();
            out.extend(&old_text[..start]);
            out.push_str(&new_text);
            out.extend(&old_text[end..]);
            CellValue::Text(out)
        }
        "NUMBERVALUE" => {
            if args.is_empty() {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let text = str_arg!(0).trim().to_string();
            let dec_sep = if args.len() >= 2 {
                str_arg!(1)
            } else {
                ".".to_string()
            };
            let grp_sep = if args.len() >= 3 {
                str_arg!(2)
            } else {
                ",".to_string()
            };
            let mut norm = text.replace(' ', "");
            if !grp_sep.is_empty() {
                norm = norm.replace(&grp_sep, "");
            }
            if !dec_sep.is_empty() && dec_sep != "." {
                norm = norm.replace(&dec_sep, ".");
            }
            let mut pct_count = 0i32;
            while norm.ends_with('%') {
                norm.pop();
                pct_count += 1;
            }
            match norm.parse::<f64>() {
                Ok(n) => CellValue::Number(n / 100f64.powi(pct_count)),
                Err(_) => CellValue::Error("#VALUE!".into()),
            }
        }
        "DOLLAR" => {
            let Some(n) = num_opt!(0) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let decimals = num_arg!(1, 2.0).trunc() as i32;
            let rounded = round_to_decimals(n, decimals);
            let d = decimals.max(0) as usize;
            let formatted_abs = format_with_commas(rounded.abs(), d);
            if rounded < 0.0 {
                CellValue::Text(format!("(${formatted_abs})"))
            } else {
                CellValue::Text(format!("${formatted_abs}"))
            }
        }
        "FIXED" => {
            let Some(n) = num_opt!(0) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let decimals = num_arg!(1, 2.0).trunc() as i32;
            let no_commas = eval_arg!(2).is_some_and(|v| is_truthy(&v));
            let rounded = round_to_decimals(n, decimals);
            let d = decimals.max(0) as usize;
            let s = if no_commas {
                format!("{rounded:.d$}")
            } else {
                let abs_s = format_with_commas(rounded.abs(), d);
                if rounded < 0.0 {
                    format!("-{abs_s}")
                } else {
                    abs_s
                }
            };
            CellValue::Text(s)
        }
        "TEXTJOIN" => {
            if args.len() < 3 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let delim = str_arg!(0);
            let ignore_empty = eval_arg!(1).is_some_and(|v| is_truthy(&v));
            let vals = wb.collect_values(si, &args[2..], cache, visiting);
            let parts: Vec<String> = vals
                .into_iter()
                .map(|v| v.display())
                .filter(|s| !ignore_empty || !s.is_empty())
                .collect();
            CellValue::Text(parts.join(&delim))
        }
        "TEXT" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let val = wb.eval_expr_at(si, cur_pos, &args[0], cache, visiting);
            let fmt = str_arg!(1);
            CellValue::Text(format_excel_text(&val, &fmt))
        }

        // -----------------------------------------------------------------
        // Date & Time
        // -----------------------------------------------------------------
        "NOW" => {
            let iso = vellum_core::now_iso();
            let clean = iso.replace('T', " ");
            let trimmed = clean.get(..19).unwrap_or(&clean);
            CellValue::Text(trimmed.to_string())
        }
        "TIME" => {
            if args.len() < 3 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let h = num_arg!(0, 0.0).trunc() as i64;
            let m = num_arg!(1, 0.0).trunc() as i64;
            let s = num_arg!(2, 0.0).trunc() as i64;
            let total_secs = (h * 3600 + m * 60 + s).rem_euclid(86_400);
            CellValue::Number(total_secs as f64 / 86_400.0)
        }
        "HOUR" => match eval_arg!(0).as_ref().and_then(parse_time_hms) {
            Some((h, _, _)) => CellValue::Number(h as f64),
            None => CellValue::Error("#VALUE!".into()),
        },
        "MINUTE" => match eval_arg!(0).as_ref().and_then(parse_time_hms) {
            Some((_, m, _)) => CellValue::Number(m as f64),
            None => CellValue::Error("#VALUE!".into()),
        },
        "SECOND" => match eval_arg!(0).as_ref().and_then(parse_time_hms) {
            Some((_, _, s)) => CellValue::Number(s as f64),
            None => CellValue::Error("#VALUE!".into()),
        },
        "WEEKDAY" => {
            let Some(days) = eval_arg!(0).as_ref().and_then(parse_date_days) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let ret_type = num_arg!(1, 1.0).trunc() as i32;
            // 1970-01-01 (day 0) was Thursday -> Sunday=0 is (days + 4) mod 7.
            let sun0 = (days + 4).rem_euclid(7);
            let wd = match ret_type {
                1 => sun0 + 1,
                2 => ((sun0 + 6) % 7) + 1,
                3 => (sun0 + 6) % 7,
                _ => return Some(CellValue::Error("#NUM!".into())),
            };
            CellValue::Number(wd as f64)
        }
        "ISOWEEKNUM" => {
            let Some(days) = eval_arg!(0).as_ref().and_then(parse_date_days) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            CellValue::Number(iso_week_num(days) as f64)
        }
        "WEEKNUM" => {
            let Some(days) = eval_arg!(0).as_ref().and_then(parse_date_days) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let ret_type = num_arg!(1, 1.0).trunc() as i32;
            if ret_type == 21 {
                return Some(CellValue::Number(iso_week_num(days) as f64));
            }
            let week_starts_monday = matches!(ret_type, 2 | 11);
            let (y, _, _) = ymd_from_days(days);
            let jan1 = days_from_ymd(y, 1, 1);
            let doy = days - jan1; // 0-based
            let jan1_dow = if week_starts_monday {
                (jan1 + 3).rem_euclid(7) // Mon=0..Sun=6
            } else {
                (jan1 + 4).rem_euclid(7) // Sun=0..Sat=6
            };
            let wn = (doy + jan1_dow) / 7 + 1;
            CellValue::Number(wn as f64)
        }
        "EDATE" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let Some(days) = eval_arg!(0).as_ref().and_then(parse_date_days) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let months = num_arg!(1, 0.0).trunc() as i64;
            let (y, m, d) = ymd_from_days(days);
            let total_m = (m as i64 - 1) + months;
            let ny = y + total_m.div_euclid(12);
            let nm = (total_m.rem_euclid(12) + 1) as u32;
            let nd = d.min(days_in_month(ny, nm));
            CellValue::Text(format!("{ny:04}-{nm:02}-{nd:02}"))
        }
        "EOMONTH" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let Some(days) = eval_arg!(0).as_ref().and_then(parse_date_days) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let months = num_arg!(1, 0.0).trunc() as i64;
            let (y, m, _) = ymd_from_days(days);
            let total_m = (m as i64 - 1) + months;
            let ny = y + total_m.div_euclid(12);
            let nm = (total_m.rem_euclid(12) + 1) as u32;
            let nd = days_in_month(ny, nm);
            CellValue::Text(format!("{ny:04}-{nm:02}-{nd:02}"))
        }
        "DATEDIF" => {
            if args.len() < 3 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let (Some(start), Some(end)) = (
                eval_arg!(0).as_ref().and_then(parse_date_days),
                eval_arg!(1).as_ref().and_then(parse_date_days),
            ) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            if start > end {
                return Some(CellValue::Error("#NUM!".into()));
            }
            let unit = str_arg!(2).to_ascii_uppercase();
            let (sy, sm, sd) = ymd_from_days(start);
            let (ey, em, ed) = ymd_from_days(end);
            let val = match unit.as_str() {
                "D" => end - start,
                "Y" => {
                    let mut years = ey - sy;
                    if (em, ed) < (sm, sd) {
                        years -= 1;
                    }
                    years.max(0)
                }
                "M" => {
                    let mut months = (ey - sy) * 12 + (em as i64 - sm as i64);
                    if ed < sd {
                        months -= 1;
                    }
                    months.max(0)
                }
                "YM" => {
                    let mut months = em as i64 - sm as i64;
                    if ed < sd {
                        months -= 1;
                    }
                    months.rem_euclid(12)
                }
                "MD" => {
                    if ed >= sd {
                        (ed - sd) as i64
                    } else {
                        let prev_m = if em == 1 { 12 } else { em - 1 };
                        let prev_y = if em == 1 { ey - 1 } else { ey };
                        days_in_month(prev_y, prev_m) as i64 - sd as i64 + ed as i64
                    }
                }
                "YD" => {
                    let anniv_this = days_from_ymd(ey, sm as i64, sd as i64);
                    if end >= anniv_this {
                        end - anniv_this
                    } else {
                        end - days_from_ymd(ey - 1, sm as i64, sd as i64)
                    }
                }
                _ => return Some(CellValue::Error("#NUM!".into())),
            };
            CellValue::Number(val as f64)
        }
        "DAYS" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let (Some(end), Some(start)) = (
                eval_arg!(0).as_ref().and_then(parse_date_days),
                eval_arg!(1).as_ref().and_then(parse_date_days),
            ) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            CellValue::Number((end - start) as f64)
        }
        "NETWORKDAYS" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let (Some(start), Some(end)) = (
                eval_arg!(0).as_ref().and_then(parse_date_days),
                eval_arg!(1).as_ref().and_then(parse_date_days),
            ) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let holidays: HashSet<i64> = if args.len() >= 3 {
                wb.collect_values(si, &args[2..3], cache, visiting)
                    .iter()
                    .filter_map(parse_date_days)
                    .collect()
            } else {
                HashSet::new()
            };
            let (lo, hi, sign) = if start <= end {
                (start, end, 1i64)
            } else {
                (end, start, -1i64)
            };
            let mut count = 0i64;
            for d in lo..=hi {
                let mon0 = (d + 3).rem_euclid(7); // Mon=0..Fri=4, Sat=5, Sun=6
                if mon0 < 5 && !holidays.contains(&d) {
                    count += 1;
                }
            }
            CellValue::Number((count * sign) as f64)
        }
        "WORKDAY" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let Some(start) = eval_arg!(0).as_ref().and_then(parse_date_days) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let offset = num_arg!(1, 0.0).trunc() as i64;
            let holidays: HashSet<i64> = if args.len() >= 3 {
                wb.collect_values(si, &args[2..3], cache, visiting)
                    .iter()
                    .filter_map(parse_date_days)
                    .collect()
            } else {
                HashSet::new()
            };
            let mut cur = start;
            let step = if offset >= 0 { 1i64 } else { -1i64 };
            let mut rem = offset.abs();
            while rem > 0 {
                cur += step;
                let mon0 = (cur + 3).rem_euclid(7);
                if mon0 < 5 && !holidays.contains(&cur) {
                    rem -= 1;
                }
            }
            let (y, m, d) = ymd_from_days(cur);
            CellValue::Text(format!("{y:04}-{m:02}-{d:02}"))
        }
        "DATEVALUE" => {
            let s = str_arg!(0);
            match parse_date_days(&CellValue::Text(s)) {
                Some(days) => CellValue::Number((days + EXCEL_EPOCH_OFFSET) as f64),
                None => CellValue::Error("#VALUE!".into()),
            }
        }
        "TIMEVALUE" => {
            let s = str_arg!(0);
            match parse_time_hms(&CellValue::Text(s)) {
                Some((h, m, sec)) => {
                    let total = h as f64 * 3600.0 + m as f64 * 60.0 + sec as f64;
                    CellValue::Number(total / 86_400.0)
                }
                None => CellValue::Error("#VALUE!".into()),
            }
        }

        // -----------------------------------------------------------------
        // Lookup & Dynamic Array
        // -----------------------------------------------------------------
        "CHOOSE" => {
            if args.len() < 2 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let Some(idx_raw) = num_opt!(0) else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            let idx = idx_raw.trunc() as isize;
            if idx < 1 || (idx as usize) >= args.len() {
                CellValue::Error("#VALUE!".into())
            } else {
                wb.eval_expr_at(si, cur_pos, &args[idx as usize], cache, visiting)
            }
        }
        "HLOOKUP" => {
            if args.len() < 3 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let needle_val = wb.eval_expr_at(si, cur_pos, &args[0], cache, visiting);
            let needle = needle_val.display();
            let row_idx_raw = num_arg!(2, 0.0);
            if row_idx_raw < 1.0 {
                return Some(CellValue::Error("#VALUE!".into()));
            }
            let row_offset = row_idx_raw.trunc() as usize - 1;
            let approx = args
                .get(3)
                .map(|a| {
                    let v = wb.eval_expr_at(si, cur_pos, a, cache, visiting);
                    match v {
                        CellValue::Bool(b) => b,
                        CellValue::Number(n) => n != 0.0,
                        _ => true,
                    }
                })
                .unwrap_or(true);
            if let Some((start, end)) = args[1].trim().split_once(':')
                && let (Some((s1, r1, c1)), Some((_, r2, c2))) =
                    (wb.resolve_ref(si, start), wb.resolve_ref(si, end))
            {
                let (rmin, rmax) = (r1.min(r2), r1.max(r2));
                let (cmin, cmax) = (c1.min(c2), c1.max(c2));
                if rmin + row_offset > rmax {
                    return Some(CellValue::Error("#REF!".into()));
                }
                if !approx {
                    for c in cmin..=cmax {
                        let kv = wb.eval_cell_cached(s1, rmin, c, cache, visiting);
                        let matched = match (kv.as_f64(), needle_val.as_f64()) {
                            (Some(a), Some(b)) => (a - b).abs() < 1e-12,
                            _ => crate::wildcard_match_ci(&kv.display(), &needle),
                        };
                        if matched {
                            return Some(wb.eval_cell_cached(
                                s1,
                                rmin + row_offset,
                                c,
                                cache,
                                visiting,
                            ));
                        }
                    }
                } else {
                    let mut best_col: Option<usize> = None;
                    for c in cmin..=cmax {
                        let kv = wb.eval_cell_cached(s1, rmin, c, cache, visiting);
                        let le = match (kv.as_f64(), needle_val.as_f64()) {
                            (Some(a), Some(b)) => a <= b,
                            _ => kv.display().to_lowercase() <= needle.to_lowercase(),
                        };
                        if le {
                            best_col = Some(c);
                        } else {
                            break;
                        }
                    }
                    if let Some(bc) = best_col {
                        return Some(wb.eval_cell_cached(
                            s1,
                            rmin + row_offset,
                            bc,
                            cache,
                            visiting,
                        ));
                    }
                }
            }
            CellValue::Error("#N/A".into())
        }
        "ROWS" => {
            let Some(arg) = args.first() else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            if let Some((start, end)) = arg.trim().split_once(':')
                && let (Some((_, r1, _)), Some((_, r2, _))) =
                    (wb.resolve_ref(si, start), wb.resolve_ref(si, end))
            {
                CellValue::Number((r1.abs_diff(r2) + 1) as f64)
            } else if wb.resolve_ref(si, arg).is_some() {
                CellValue::Number(1.0)
            } else {
                CellValue::Error("#VALUE!".into())
            }
        }
        "COLUMNS" => {
            let Some(arg) = args.first() else {
                return Some(CellValue::Error("#VALUE!".into()));
            };
            if let Some((start, end)) = arg.trim().split_once(':')
                && let (Some((_, _, c1)), Some((_, _, c2))) =
                    (wb.resolve_ref(si, start), wb.resolve_ref(si, end))
            {
                CellValue::Number((c1.abs_diff(c2) + 1) as f64)
            } else if wb.resolve_ref(si, arg).is_some() {
                CellValue::Number(1.0)
            } else {
                CellValue::Error("#VALUE!".into())
            }
        }
        "ROW" => {
            if let Some(arg) = args.first() {
                if let Some((start, end)) = arg.trim().split_once(':')
                    && let (Some((_, r1, _)), Some((_, r2, _))) =
                        (wb.resolve_ref(si, start), wb.resolve_ref(si, end))
                {
                    CellValue::Number((r1.min(r2) + 1) as f64)
                } else if let Some((_, r, _)) = wb.resolve_ref(si, arg) {
                    CellValue::Number((r + 1) as f64)
                } else {
                    CellValue::Error("#VALUE!".into())
                }
            } else if let Some((r, _)) = cur_pos {
                CellValue::Number((r + 1) as f64)
            } else {
                CellValue::Error("#VALUE!".into())
            }
        }
        "COLUMN" => {
            if let Some(arg) = args.first() {
                if let Some((start, end)) = arg.trim().split_once(':')
                    && let (Some((_, _, c1)), Some((_, _, c2))) =
                        (wb.resolve_ref(si, start), wb.resolve_ref(si, end))
                {
                    CellValue::Number((c1.min(c2) + 1) as f64)
                } else if let Some((_, _, c)) = wb.resolve_ref(si, arg) {
                    CellValue::Number((c + 1) as f64)
                } else {
                    CellValue::Error("#VALUE!".into())
                }
            } else if let Some((_, c)) = cur_pos {
                CellValue::Number((c + 1) as f64)
            } else {
                CellValue::Error("#VALUE!".into())
            }
        }
        "UNIQUE" | "SORT" | "FILTER" => {
            let grid = eval_dynamic_array(wb, si, cur_pos, name, args, cache, visiting);
            match grid {
                Ok(rows) => rows
                    .first()
                    .and_then(|r| r.first())
                    .cloned()
                    .unwrap_or(CellValue::Error("#CALC!".into())),
                Err(e) => e,
            }
        }

        _ => return None,
    };

    Some(result)
}

/// Evaluates dynamic array functions (`UNIQUE`, `SORT`, `FILTER`) into a 2D spill grid.
pub(crate) fn eval_dynamic_array(
    wb: &Workbook,
    si: usize,
    cur_pos: Option<(usize, usize)>,
    name: &str,
    args: &[String],
    cache: &mut HashMap<CellCoord, CellValue>,
    visiting: &mut HashSet<CellCoord>,
) -> Result<Vec<Vec<CellValue>>, CellValue> {
    match name {
        "UNIQUE" => {
            let Some(range_arg) = args.first() else {
                return Err(CellValue::Error("#VALUE!".into()));
            };
            let by_col = args
                .get(1)
                .map(|a| is_truthy(&wb.eval_expr_at(si, cur_pos, a, cache, visiting)))
                .unwrap_or(false);
            let grid = eval_range_2d(wb, si, cur_pos, range_arg, cache, visiting);
            if by_col && !grid.is_empty() {
                let nrows = grid.len();
                let ncols = grid[0].len();
                let mut seen: Vec<Vec<String>> = Vec::new();
                let mut kept_cols = Vec::new();
                for c in 0..ncols {
                    let key: Vec<String> = (0..nrows).map(|r| grid[r][c].display()).collect();
                    if !seen.contains(&key) {
                        seen.push(key);
                        kept_cols.push(c);
                    }
                }
                let out = (0..nrows)
                    .map(|r| kept_cols.iter().map(|&c| grid[r][c].clone()).collect())
                    .collect();
                Ok(out)
            } else {
                let mut seen: Vec<Vec<String>> = Vec::new();
                let mut out = Vec::new();
                for row in grid {
                    let key: Vec<String> = row.iter().map(|v| v.display()).collect();
                    if !seen.contains(&key) {
                        seen.push(key);
                        out.push(row);
                    }
                }
                Ok(out)
            }
        }
        "SORT" => {
            let Some(range_arg) = args.first() else {
                return Err(CellValue::Error("#VALUE!".into()));
            };
            let sort_idx = args
                .get(1)
                .and_then(|a| wb.eval_expr_at(si, cur_pos, a, cache, visiting).as_f64())
                .unwrap_or(1.0)
                .trunc() as isize;
            let sort_order = args
                .get(2)
                .and_then(|a| wb.eval_expr_at(si, cur_pos, a, cache, visiting).as_f64())
                .unwrap_or(1.0)
                .trunc() as i32;
            let mut grid = eval_range_2d(wb, si, cur_pos, range_arg, cache, visiting);
            if sort_idx < 1 || grid.is_empty() {
                return Err(CellValue::Error("#VALUE!".into()));
            }
            let col = (sort_idx - 1) as usize;
            if col >= grid[0].len() {
                return Err(CellValue::Error("#VALUE!".into()));
            }
            let asc = sort_order >= 0;
            grid.sort_by(|a, b| {
                let ord = compare_cell_values(&a[col], &b[col]);
                if asc { ord } else { ord.reverse() }
            });
            Ok(grid)
        }
        "FILTER" => {
            if args.len() < 2 {
                return Err(CellValue::Error("#VALUE!".into()));
            }
            let grid = eval_range_2d(wb, si, cur_pos, &args[0], cache, visiting);
            let include = eval_include_mask(wb, si, cur_pos, &args[1], cache, visiting);
            let mut out = Vec::new();
            for (r, row) in grid.into_iter().enumerate() {
                if include.get(r).copied().unwrap_or(false) {
                    out.push(row);
                }
            }
            if out.is_empty() {
                if let Some(if_empty) = args.get(2) {
                    let v = wb.eval_expr_at(si, cur_pos, if_empty, cache, visiting);
                    Ok(vec![vec![v]])
                } else {
                    Err(CellValue::Error("#CALC!".into()))
                }
            } else {
                Ok(out)
            }
        }
        _ => Err(CellValue::Error("#NAME?".into())),
    }
}

fn eval_range_2d(
    wb: &Workbook,
    si: usize,
    cur_pos: Option<(usize, usize)>,
    expr: &str,
    cache: &mut HashMap<CellCoord, CellValue>,
    visiting: &mut HashSet<CellCoord>,
) -> Vec<Vec<CellValue>> {
    let trimmed = expr.trim();
    if let Some(lp) = trimmed.find('(')
        && trimmed.ends_with(')')
    {
        let fname = trimmed[..lp].trim().to_ascii_uppercase();
        if matches!(fname.as_str(), "UNIQUE" | "SORT" | "FILTER") {
            let inner = &trimmed[lp + 1..trimmed.len() - 1];
            let nested_args = super::split_args(inner);
            if let Ok(grid) =
                eval_dynamic_array(wb, si, cur_pos, &fname, &nested_args, cache, visiting)
            {
                return grid;
            }
        }
    }
    if let Some((start, end)) = trimmed.split_once(':')
        && let (Some((s1, r1, c1)), Some((_, r2, c2))) =
            (wb.resolve_ref(si, start), wb.resolve_ref(si, end))
    {
        let mut rows = Vec::new();
        for r in r1.min(r2)..=r1.max(r2) {
            let mut row = Vec::new();
            for c in c1.min(c2)..=c1.max(c2) {
                row.push(wb.eval_cell_cached(s1, r, c, cache, visiting));
            }
            rows.push(row);
        }
        return rows;
    }
    vec![vec![wb.eval_expr_at(si, cur_pos, trimmed, cache, visiting)]]
}

/// Evaluates a FILTER `include` expression such as `B1:B5>10`, `A1:A5="East"`, or a boolean range.
fn eval_include_mask(
    wb: &Workbook,
    si: usize,
    cur_pos: Option<(usize, usize)>,
    expr: &str,
    cache: &mut HashMap<CellCoord, CellValue>,
    visiting: &mut HashSet<CellCoord>,
) -> Vec<bool> {
    let e = expr.trim();
    for op in ["<=", ">=", "<>", "=", "<", ">"] {
        if let Some((lhs, _, rhs)) = crate::split_binary_op(e, &[op], false) {
            let lvals = wb.collect_values(si, &[lhs.to_string()], cache, visiting);
            let rvals = if rhs.contains(':') {
                wb.collect_values(si, &[rhs.to_string()], cache, visiting)
            } else {
                let rv = wb.eval_expr_at(si, cur_pos, rhs, cache, visiting);
                vec![rv; lvals.len()]
            };
            return lvals
                .iter()
                .zip(rvals.iter())
                .map(|(lv, rv)| {
                    let res = crate::apply_op(lv, op, rv);
                    is_truthy(&res)
                })
                .collect();
        }
    }
    wb.collect_values(si, &[e.to_string()], cache, visiting)
        .iter()
        .map(is_truthy)
        .collect()
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = b;
        b = a % b;
        a = t;
    }
    a
}

fn is_truthy(v: &CellValue) -> bool {
    match v {
        CellValue::Bool(b) => *b,
        CellValue::Number(n) => *n != 0.0,
        _ => false,
    }
}

fn values_equal(a: &CellValue, b: &CellValue) -> bool {
    match (a, b) {
        (CellValue::Number(x), CellValue::Number(y)) => (x - y).abs() < 1e-12,
        (CellValue::Bool(x), CellValue::Bool(y)) => x == y,
        _ => a.display().eq_ignore_ascii_case(&b.display()),
    }
}

fn compare_cell_values(a: &CellValue, b: &CellValue) -> std::cmp::Ordering {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
        _ => a.display().to_lowercase().cmp(&b.display().to_lowercase()),
    }
}

fn sample_var(nums: &[f64]) -> CellValue {
    if nums.len() < 2 {
        return CellValue::Error("#DIV/0!".into());
    }
    let mean = nums.iter().sum::<f64>() / nums.len() as f64;
    CellValue::Number(
        nums.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (nums.len() as f64 - 1.0),
    )
}

fn pop_var(nums: &[f64]) -> CellValue {
    if nums.is_empty() {
        return CellValue::Error("#DIV/0!".into());
    }
    let mean = nums.iter().sum::<f64>() / nums.len() as f64;
    CellValue::Number(nums.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / nums.len() as f64)
}

fn sample_stdev(nums: &[f64]) -> CellValue {
    match sample_var(nums) {
        CellValue::Number(v) => CellValue::Number(v.sqrt()),
        e => e,
    }
}

fn pop_stdev(nums: &[f64]) -> CellValue {
    match pop_var(nums) {
        CellValue::Number(v) => CellValue::Number(v.sqrt()),
        e => e,
    }
}

fn percentile_inc(sorted: &[f64], k: f64) -> f64 {
    if sorted.len() == 1 {
        return sorted[0];
    }
    let idx = k * (sorted.len() - 1) as f64;
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    let frac = idx - lo as f64;
    sorted[lo] + frac * (sorted[hi] - sorted[lo])
}

fn collect_paired_numbers(
    wb: &Workbook,
    si: usize,
    a_arg: &str,
    b_arg: &str,
    cache: &mut HashMap<CellCoord, CellValue>,
    visiting: &mut HashSet<CellCoord>,
) -> (Vec<f64>, Vec<f64>) {
    let va = wb.collect_values(si, &[a_arg.to_string()], cache, visiting);
    let vb = wb.collect_values(si, &[b_arg.to_string()], cache, visiting);
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    for (a, b) in va.iter().zip(vb.iter()) {
        if let (Some(x), Some(y)) = (a.as_f64(), b.as_f64()) {
            xs.push(x);
            ys.push(y);
        }
    }
    (xs, ys)
}

fn pearson_correl(xs: &[f64], ys: &[f64]) -> Option<f64> {
    if xs.len() < 2 || xs.len() != ys.len() {
        return None;
    }
    let n = xs.len() as f64;
    let mx = xs.iter().sum::<f64>() / n;
    let my = ys.iter().sum::<f64>() / n;
    let mut num = 0.0;
    let mut dx2 = 0.0;
    let mut dy2 = 0.0;
    for (x, y) in xs.iter().zip(ys.iter()) {
        let dx = x - mx;
        let dy = y - my;
        num += dx * dy;
        dx2 += dx * dx;
        dy2 += dy * dy;
    }
    let denom = (dx2 * dy2).sqrt();
    if denom == 0.0 {
        None
    } else {
        Some(num / denom)
    }
}

fn linear_regression(xs: &[f64], ys: &[f64]) -> Option<(f64, f64)> {
    if xs.len() < 2 || xs.len() != ys.len() {
        return None;
    }
    let n = xs.len() as f64;
    let mx = xs.iter().sum::<f64>() / n;
    let my = ys.iter().sum::<f64>() / n;
    let mut num = 0.0;
    let mut den = 0.0;
    for (x, y) in xs.iter().zip(ys.iter()) {
        let dx = x - mx;
        num += dx * (y - my);
        den += dx * dx;
    }
    if den == 0.0 {
        return None;
    }
    let slope = num / den;
    let intercept = my - slope * mx;
    Some((slope, intercept))
}

fn calc_pmt(rate: f64, nper: f64, pv: f64, fv: f64, pmt_type: f64) -> f64 {
    if rate == 0.0 {
        -(pv + fv) / nper
    } else {
        let f = (1.0 + rate).powf(nper);
        -rate * (pv * f + fv) / ((1.0 + rate * pmt_type) * (f - 1.0))
    }
}

fn calc_fv(rate: f64, nper: f64, pmt: f64, pv: f64, pmt_type: f64) -> f64 {
    if rate == 0.0 {
        -(pv + pmt * nper)
    } else {
        let f = (1.0 + rate).powf(nper);
        -(pv * f + pmt * (1.0 + rate * pmt_type) * (f - 1.0) / rate)
    }
}

fn solve_rate(nper: f64, pmt: f64, pv: f64, fv: f64, pmt_type: f64, guess: f64) -> Option<f64> {
    if nper <= 0.0 {
        return None;
    }
    let mut r = guess;
    for _ in 0..100 {
        let f = tvm_residual(r, nper, pmt, pv, fv, pmt_type);
        if f.abs() < 1e-10 {
            return Some(r);
        }
        let eps = 1e-7;
        let df = (tvm_residual(r + eps, nper, pmt, pv, fv, pmt_type)
            - tvm_residual(r - eps, nper, pmt, pv, fv, pmt_type))
            / (2.0 * eps);
        if df.abs() < 1e-14 || !df.is_finite() {
            return None;
        }
        let next = r - f / df;
        if !next.is_finite() || next <= -1.0 {
            return None;
        }
        if (next - r).abs() < 1e-10 {
            return Some(next);
        }
        r = next;
    }
    None
}

fn tvm_residual(r: f64, nper: f64, pmt: f64, pv: f64, fv: f64, pmt_type: f64) -> f64 {
    if r.abs() < 1e-12 {
        pv + pmt * nper + fv
    } else {
        let pow = (1.0 + r).powf(nper);
        pv * pow + pmt * (1.0 + r * pmt_type) * (pow - 1.0) / r + fv
    }
}

fn solve_irr(flows: &[f64], guess: f64) -> Option<f64> {
    if flows.len() < 2 {
        return None;
    }
    let mut r = guess;
    for _ in 0..100 {
        let mut npv = 0.0;
        let mut dnpv = 0.0;
        for (i, &cf) in flows.iter().enumerate() {
            let t = i as f64;
            let denom = (1.0 + r).powf(t);
            npv += cf / denom;
            if i > 0 {
                dnpv -= t * cf / (denom * (1.0 + r));
            }
        }
        if npv.abs() < 1e-10 {
            return Some(r);
        }
        if dnpv.abs() < 1e-14 || !dnpv.is_finite() {
            return None;
        }
        let next = r - npv / dnpv;
        if !next.is_finite() || next <= -1.0 {
            return None;
        }
        if (next - r).abs() < 1e-10 {
            return Some(next);
        }
        r = next;
    }
    None
}

fn round_to_decimals(val: f64, decimals: i32) -> f64 {
    let mult = 10f64.powi(decimals);
    (val * mult).round() / mult
}

fn format_with_commas(abs_val: f64, decimals: usize) -> String {
    let raw = format!("{abs_val:.decimals$}");
    let (int_part, frac_part) = match raw.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (raw.as_str(), None),
    };
    let mut grouped = String::with_capacity(int_part.len() + int_part.len() / 3);
    for (idx, ch) in int_part.chars().enumerate() {
        if idx > 0 && (int_part.len() - idx) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    match frac_part {
        Some(f) if !f.is_empty() => format!("{grouped}.{f}"),
        _ => grouped,
    }
}

fn format_excel_text(val: &CellValue, fmt: &str) -> String {
    let f = fmt.trim();
    if let Some(n) = val.as_f64() {
        if f.ends_with('%') {
            let body = f.trim_end_matches('%');
            let decimals = body.split_once('.').map(|(_, d)| d.len()).unwrap_or(0);
            return format!("{:.decimals$}%", n * 100.0);
        }
        if f.starts_with('$') {
            let body = f.trim_start_matches('$');
            let decimals = body.split_once('.').map(|(_, d)| d.len()).unwrap_or(0);
            let s = format_with_commas(n.abs(), decimals);
            return if n < 0.0 {
                format!("-${s}")
            } else {
                format!("${s}")
            };
        }
        if f.contains('.') {
            let decimals = f
                .split_once('.')
                .map(|(_, d)| d.chars().filter(|&c| c == '0' || c == '#').count())
                .unwrap_or(0);
            if f.contains(',') {
                let s = format_with_commas(n.abs(), decimals);
                return if n < 0.0 { format!("-{s}") } else { s };
            }
            return format!("{n:.decimals$}");
        }
        if f.contains(',') {
            let s = format_with_commas(n.abs(), 0);
            return if n < 0.0 { format!("-{s}") } else { s };
        }
        if f == "0" {
            return format!("{}", n.round() as i64);
        }
        if f.chars().all(|c| c == '0') && !f.is_empty() {
            return format!("{:0width$}", n.round() as i64, width = f.len());
        }
    }
    if let Some(days) = parse_date_days(val) {
        let (y, m, d) = ymd_from_days(days);
        let up = f.to_ascii_lowercase();
        if up.contains("yyyy") || up.contains("mm") || up.contains("dd") {
            return up
                .replace("yyyy", &format!("{y:04}"))
                .replace("yy", &format!("{:02}", y.rem_euclid(100)))
                .replace("mm", &format!("{m:02}"))
                .replace("dd", &format!("{d:02}"));
        }
    }
    val.display()
}

fn find_wildcard_pos(hay: &[char], pat: &[char]) -> Option<usize> {
    if pat.is_empty() {
        return Some(0);
    }
    for start in 0..=hay.len() {
        if wildcard_prefix_match(&hay[start..], pat) {
            return Some(start);
        }
    }
    None
}

fn wildcard_prefix_match(text: &[char], pat: &[char]) -> bool {
    if pat.is_empty() {
        return true;
    }
    match pat[0] {
        '*' => {
            for skip in 0..=text.len() {
                if wildcard_prefix_match(&text[skip..], &pat[1..]) {
                    return true;
                }
            }
            false
        }
        '?' => !text.is_empty() && wildcard_prefix_match(&text[1..], &pat[1..]),
        ch => !text.is_empty() && text[0] == ch && wildcard_prefix_match(&text[1..], &pat[1..]),
    }
}

fn is_leap_year(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(y) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

fn iso_week_num(days: i64) -> i64 {
    let mon0 = (days + 3).rem_euclid(7); // Mon=0..Sun=6
    let thursday = days + (3 - mon0);
    let (ty, _, _) = ymd_from_days(thursday);
    let jan4 = days_from_ymd(ty, 1, 4);
    let jan4_mon0 = (jan4 + 3).rem_euclid(7);
    let first_thursday = jan4 + (3 - jan4_mon0);
    ((thursday - first_thursday) / 7) + 1
}

/// Parses a `CellValue` into Unix epoch days (1970-01-01 = 0).
fn parse_date_days(val: &CellValue) -> Option<i64> {
    match val {
        CellValue::Number(n) if n.is_finite() => Some(n.floor() as i64 - EXCEL_EPOCH_OFFSET),
        CellValue::Text(s) => {
            let trimmed = s.trim();
            let date_part = trimmed.split(['T', ' ']).next().unwrap_or(trimmed);
            let sep = if date_part.contains('-') {
                '-'
            } else if date_part.contains('/') {
                '/'
            } else {
                return None;
            };
            let parts: Vec<&str> = date_part.split(sep).collect();
            if parts.len() != 3 {
                return None;
            }
            let y: i64 = parts[0].parse().ok()?;
            let m: i64 = parts[1].parse().ok()?;
            let d: i64 = parts[2].parse().ok()?;
            if !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m as u32) as i64 {
                return None;
            }
            Some(days_from_ymd(y, m, d))
        }
        _ => None,
    }
}

/// Parses a `CellValue` into `(hour, minute, second)`.
fn parse_time_hms(val: &CellValue) -> Option<(u32, u32, u32)> {
    match val {
        CellValue::Number(n) if n.is_finite() => {
            let frac = n.rem_euclid(1.0);
            let total_secs = (frac * 86_400.0).round() as u32 % 86_400;
            Some((total_secs / 3600, (total_secs % 3600) / 60, total_secs % 60))
        }
        CellValue::Text(s) => {
            let trimmed = s.trim();
            let time_part = if let Some((_, tp)) = trimmed.split_once('T') {
                tp
            } else if let Some((_, tp)) = trimmed.split_once(' ') {
                tp
            } else {
                trimmed
            };
            let time_part = time_part.trim_end_matches('Z').split(['+', '.']).next()?;
            let parts: Vec<&str> = time_part.split(':').collect();
            if parts.len() < 2 || parts.len() > 3 {
                return None;
            }
            let h: u32 = parts[0].parse().ok()?;
            let m: u32 = parts[1].parse().ok()?;
            let sec: u32 = parts.get(2).map(|p| p.parse().ok()).unwrap_or(Some(0))?;
            if h >= 24 || m >= 60 || sec >= 60 {
                return None;
            }
            Some((h, m, sec))
        }
        _ => None,
    }
}
