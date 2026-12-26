use super::{FrameHeader, Request, connect, receive};
use anyhow::{Result, ensure};
use std::{
    path::Path,
    time::{Duration, Instant},
};

/// Measure local frame delivery, excluding connection setup and the first frame.
pub fn benchmark(socket: &Path, path: String, fps: u32, count: usize) -> Result<String> {
    ensure!(count >= 2, "need at least two frames");
    let mut stream = connect(socket, &Request::Stream { path, fps })?;
    let mut frames = FrameHeader::default();
    frames.check(&receive(&mut stream)?)?;
    let mut intervals = Vec::new();
    let mut previous = Instant::now();
    for _ in 1..count {
        let data = receive(&mut stream)?;
        let now = Instant::now();
        frames.check(&data)?;
        intervals.push(now - previous);
        previous = now;
    }

    let (w, h) = frames.size.unwrap();
    Ok(format!(
        "{w}x{h} {count} frames, {}",
        stats(&mut intervals)?
    ))
}

fn stats(intervals: &mut [Duration]) -> Result<String> {
    let elapsed = intervals.iter().sum::<Duration>().as_secs_f64();
    ensure!(elapsed > 0.0, "no elapsed time");
    let n = intervals.len();
    intervals.sort_unstable();
    let ms = |i: usize| intervals[i].as_secs_f64() * 1000.0;
    let fps = n as f64 / elapsed;
    let median = (ms((n - 1) / 2) + ms(n / 2)) / 2.0;
    Ok(format!(
        "{fps:.2} fps, median {median:.2} ms, max {:.2} ms",
        ms(n - 1)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_rate_and_median_cover_even_and_odd_interval_counts() {
        let mut times = [40, 10, 20, 30].map(Duration::from_millis);
        assert_eq!(
            stats(&mut times).unwrap(),
            "40.00 fps, median 25.00 ms, max 40.00 ms"
        );
        assert_eq!(
            stats(&mut times[..3]).unwrap(),
            "50.00 fps, median 20.00 ms, max 30.00 ms"
        );
        assert!(stats(&mut [Duration::ZERO]).is_err());
    }
}
