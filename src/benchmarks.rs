use std::{
    hint::black_box,
    time::{Duration, Instant},
};

const SAMPLE_TIME: Duration = Duration::from_millis(40);

pub(crate) fn measure(name: &str, operations: usize, mut batch: impl FnMut()) {
    let mut sample = || {
        let start = Instant::now();
        let mut batches = 0;
        loop {
            batch();
            batches += 1;
            let elapsed = start.elapsed();
            if elapsed >= SAMPLE_TIME {
                return elapsed.as_secs_f64() * 1e9 / (batches * operations) as f64;
            }
        }
    };
    sample();
    let mut samples = [0.0; 9];
    samples.fill_with(sample);
    samples.sort_unstable_by(f64::total_cmp);
    println!(
        "BENCH {name} p25={:.2} median={:.2} p75={:.2} ns/op",
        samples[2], samples[4], samples[6]
    );
}

#[test]
#[ignore = "manual release benchmark"]
fn perf_snowflake() {
    let ids = [
        "175928847299117063",
        "1122334455667788990",
        "18446744073709551615",
        "1370123456789012345",
    ];
    let json = ids.map(|id| format!("\"{id}\""));
    measure("snowflake/parse", 1024, || {
        for index in 0..1024 {
            black_box(
                black_box(ids[index % ids.len()])
                    .parse::<crate::UserId>()
                    .unwrap(),
            );
        }
    });
    measure("snowflake/json", 1024, || {
        for index in 0..1024 {
            let wire = black_box(&json[index % json.len()]);
            black_box(serde_json::from_str::<crate::UserId>(wire).unwrap());
        }
    });
}
