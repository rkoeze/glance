//! One standalone benchmark job, driven by pi_benchmarks/scripts/glance-v1/run.py.
use glance::{Error, Inspection, Metadata, PreparedImage, Rect, Request, inspect, open};
use serde::Deserialize;
use serde_json::json;
use std::{fs, hint::black_box, io::Read, path::PathBuf, time::Instant};

#[derive(Deserialize)]
struct Job {
    mode: String,
    paths: Vec<PathBuf>,
    requests: Vec<Request>,
    iterations: usize,
    directory: PathBuf,
    selection: Option<Rect>,
}

fn headers(job: &Job) -> glance::Result<(Vec<Metadata>, usize)> {
    let mut read = 0;
    let mut metadata = Vec::new();
    for path in &job.paths {
        let mut file = fs::File::open(path)?;
        let len = file.metadata()?.len() as usize;
        let mut prefix = vec![0; 4096.min(len)];
        let mut offset = 0;
        loop {
            file.read_exact(&mut prefix[offset..])?;
            offset = prefix.len();
            match inspect(&prefix, len)? {
                Inspection::NeedMore(n) => prefix.resize(n, 0),
                Inspection::Ready(m) => {
                    read += prefix.len();
                    metadata.push(m);
                    break;
                }
            }
        }
    }
    Ok((metadata, read))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("ready");
    let job: Job = serde_json::from_reader(std::io::stdin())?;
    let path = &job.paths[0];
    let mode = job.mode.as_str();
    let retained = (mode == "query").then(|| headers(&job).unwrap().0);
    let decoded = (mode == "crops").then(|| open(path).unwrap().decode().unwrap());
    let original = (mode == "reuse").then(|| open(path).unwrap());
    let saved = original
        .as_ref()
        .map(|s| s.prepare(&job.requests[0]).unwrap());
    let mut samples = Vec::with_capacity(job.iterations);
    let mut views = Vec::new();
    let mut error = None;
    let mut bytes_read = 0;
    let mut checksum = 0u64;
    for i in 0..=job.iterations {
        let mut images = Vec::with_capacity(job.requests.len());
        #[cfg(feature = "metrics")]
        let before = glance::metrics::counts();
        let source;
        let start = Instant::now();
        match mode {
            "prepare" => {
                source = open(path)?;
                bytes_read = source.metadata().encoded_len;
                match source.prepare(&job.requests[0]) {
                    Ok(image) => images.push(image),
                    Err(Error::Constraints(_)) => error = Some("Constraints"),
                    Err(e) => return Err(e.into()),
                }
            }
            "inspect" => {
                let (metadata, read) = headers(&job)?;
                bytes_read = read;
                checksum = black_box(
                    metadata
                        .iter()
                        .map(|m| m.width as u64 * m.height as u64)
                        .sum(),
                );
            }
            "query" => {
                checksum = black_box(retained.as_ref().unwrap())
                    .iter()
                    .map(|m| m.width as u64 * m.height as u64)
                    .sum();
            }
            "decode" => {
                source = open(path)?;
                bytes_read = source.metadata().encoded_len;
                let pixels = source.decode()?;
                black_box(&pixels);
            }
            "crops" => {
                for request in &job.requests {
                    images.push(decoded.as_ref().unwrap().prepare(request)?);
                }
            }
            "reuse" => {
                let image = saved.as_ref().unwrap();
                assert!(
                    image
                        .view
                        .compatible(black_box("v1"), black_box("v1"), &job.requests[0])
                );
                black_box(image.bytes.as_ref());
            }
            _ => panic!("unknown mode"),
        }
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        #[cfg(feature = "metrics")]
        let after = glance::metrics::counts();
        if i > 0 {
            samples.push(ms);
        }
        if i == job.iterations {
            let mut mapped = None;
            let mut output_lengths = Vec::new();
            let mut save = |image: &PreparedImage| -> glance::Result<()> {
                if let Some(rect) = job.selection {
                    mapped = Some(image.view.to_original_region(rect)?);
                }
                if job.iterations != 0 {
                    fs::write(job.directory.join(views.len().to_string()), &image.bytes)?;
                }
                output_lengths.push(image.bytes.len());
                views.push(json!(&image.view));
                Ok(())
            };
            for image in &images {
                save(image)?;
            }
            if let Some(view) = &saved {
                save(view)?;
            }
            #[cfg(feature = "metrics")]
            let counts = json!({
                "allocations": after.allocations - before.allocations,
                "allocatedBytes": after.allocated_bytes - before.allocated_bytes,
                "sourceRasters": after.source_rasters - before.source_rasters,
                "decodes": after.decodes - before.decodes,
                "encodeAttempts": after.encode_attempts - before.encode_attempts,
                "copiedBytes": after.copied_bytes - before.copied_bytes,
            });
            #[cfg(not(feature = "metrics"))]
            let counts = json!(null);
            println!(
                "{}",
                json!({"samples":samples, "views":views, "error":error, "bytesRead":bytes_read,
                "outputLengths":output_lengths, "checksum":checksum, "counts": counts, "mapped": mapped})
            );
        }
    }
    Ok(())
}
