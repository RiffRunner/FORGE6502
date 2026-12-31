//! Paired deltas use the original wait as the baseline. Cycle counts fit i64
//! even for the largest supported schedule (36,000 frames per execution).
use super::*;

fn summarize(mut samples: Vec<i64>) -> Value {
    if samples.is_empty() {
        return Value::Null;
    }
    samples.sort_unstable();
    let n = samples.len();
    let total = samples.iter().sum::<i64>();
    let mid = samples[(n - 1) / 2] + samples[n / 2];
    let median = if mid % 2 == 0 {
        json!(mid / 2)
    } else {
        json!(mid as f64 / 2.)
    };
    json!({
        "count":n, "total":total, "mean":round3(total as f64 / n as f64),
        "min":samples[0], "median":median, "p95":samples[(n*95).div_ceil(100)-1], "max":samples[n-1]
    })
}

fn round3(x: f64) -> f64 {
    (x * 1000.).round() / 1000.
}

pub(super) fn stats<'a>(xs: impl Iterator<Item = &'a Value>, k: &str) -> Value {
    summarize(xs.map(|t| t[k].as_i64().unwrap()).collect())
}

pub(super) fn savings<'a>(ticks: impl Iterator<Item = (&'a Value, &'a Value)>, key: &str) -> Value {
    let mut reference = 0i64;
    let differences: Vec<_> = ticks
        .map(|(x, y)| {
            let left = x[key].as_i64().unwrap();
            reference += left;
            left - y[key].as_i64().unwrap()
        })
        .collect();
    if differences.is_empty() {
        return Value::Null;
    }
    let positive = differences.iter().filter(|v| **v > 0).count();
    let negative = differences.iter().filter(|v| **v < 0).count();
    let equal = differences.len() - positive - negative;
    let mut report = summarize(differences);
    report["positive"] = json!(positive);
    report["negative"] = json!(negative);
    report["equal"] = json!(equal);
    report["percent"] = json!(
        (reference > 0)
            .then(|| round3(100. * report["total"].as_i64().unwrap() as f64 / reference as f64))
    );
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paired_median_and_rates() {
        assert_eq!(
            summarize(vec![27, 2, 4, 5]),
            json!({"mean":9.5,"total":38,"count":4,"min":2,"median":4.5,"p95":27,"max":27})
        );
        assert_eq!(summarize(vec![4, 2])["median"], 3);
        assert_eq!(summarize(vec![-3, 0])["median"], -1.5);
        assert_eq!(summarize(vec![-9, 0, 1])["median"], 0);
        assert_eq!(summarize(vec![]), Value::Null);
        let x = [json!({"c":2}), json!({"c":7}), json!({"c":8})];
        let y = [json!({"c":4}), json!({"c":7}), json!({"c":1})];
        assert_eq!(
            savings(x.iter().zip(&y), "c"),
            json!({"mean":1.667,"min":-2,"max":7,"median":0,"p95":7,"total":5,"count":3,"percent":29.412,"positive":1,"equal":1,"negative":1})
        );
        assert!(savings(std::iter::empty(), "c").is_null());
        let zero = json!({"c":0});
        assert_eq!(
            savings(std::iter::once((&zero, &y[0])), "c")["percent"],
            Value::Null
        );
    }
}
