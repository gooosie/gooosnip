mod image_io;
use gooosnip_ocr::{BgraImage, OcrBackend, OcrResult, RapidOcr};
use std::{
    error::Error,
    fmt::Write,
    mem::size_of,
    path::{Path, PathBuf},
    time::Instant,
};
use windows::Win32::System::{
    ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX},
    Threading::{GetCurrentProcess, GetProcessHandleCount},
};
type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

struct Args {
    assets: PathBuf,
    image: Option<PathBuf>,
    repeat: usize,
    reload: usize,
    output: Option<PathBuf>,
}
fn args() -> Result<Option<Args>> {
    let exe = std::env::current_exe()?;
    let adjacent = exe.parent().unwrap().join("assets");
    let mut out = Args {
        assets: if adjacent.is_dir() {
            adjacent
        } else {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/ocr-assets")
        },
        image: None,
        repeat: 32,
        reload: 3,
        output: None,
    };
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let arg = arg.to_str().ok_or("Invalid argument")?;
        if arg == "--help" || arg == "-h" {
            println!("ocr-verify [--assets DIR] [--image PNG/JPEG/BMP | --self-test] [--repeat 1..1000] [--reload 0..16] [--output report.json]\nocr-verify --abi\nWithout --image, generates synthetic Chinese/English light/dark/small/blank fixtures. Images stay local. No clipboard, screen capture, or network access.");
            return Ok(None);
        }
        if arg == "--abi" {
            print!("{}", gooosnip_ocr::abi_layout());
            return Ok(None);
        }
        if arg == "--self-test" {
            continue;
        }
        let value = args
            .next()
            .ok_or_else(|| format!("Missing value for {arg}"))?;
        match arg {
            "--assets" => out.assets = value.into(),
            "--image" => out.image = Some(value.into()),
            "--output" => out.output = Some(value.into()),
            "--repeat" => out.repeat = value.to_str().ok_or("Invalid repeat")?.parse()?,
            "--reload" => out.reload = value.to_str().ok_or("Invalid reload")?.parse()?,
            _ => return Err(format!("Unknown argument: {arg}").into()),
        }
    }
    if !(1..=1000).contains(&out.repeat) || out.reload > 16 {
        return Err("Invalid repeat/reload range".into());
    }
    Ok(Some(out))
}
#[derive(Clone, Copy)]
struct Resources {
    private: usize,
    handles: u32,
}
fn resources() -> Result<Resources> {
    unsafe {
        let process = GetCurrentProcess();
        let mut memory = PROCESS_MEMORY_COUNTERS_EX {
            cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        GetProcessMemoryInfo(
            process,
            (&mut memory as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            memory.cb,
        )?;
        let mut handles = 0;
        GetProcessHandleCount(process, &mut handles)?;
        Ok(Resources {
            private: memory.PrivateUsage,
            handles,
        })
    }
}
fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => {
                write!(out, "\\u{:04x}", c as u32).unwrap();
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
fn result_json(result: &OcrResult) -> String {
    let lines = result
        .lines
        .iter()
        .map(|line| {
            let corners = line
                .corners
                .iter()
                .map(|p| format!("[{},{}]", p.x, p.y))
                .collect::<Vec<_>>()
                .join(",");
            let spans = line
                .spans
                .iter()
                .map(|span| {
                    let points = span
                        .corners
                        .iter()
                        .map(|p| format!("[{},{}]", p.x, p.y))
                        .collect::<Vec<_>>()
                        .join(",");
                    format!(
                        "{{\"start\":{},\"end\":{},\"text\":{},\"corners\":[{}]}}",
                        span.range.start,
                        span.range.end,
                        quote(&line.text[span.range.clone()]),
                        points
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            format!(
                "{{\"text\":{},\"confidence\":{},\"corners\":[{}],\"spans\":[{}]}}",
                quote(&line.text),
                line.confidence
                    .map_or(String::from("null"), |n| n.to_string()),
                corners,
                spans
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"width\":{},\"height\":{},\"text\":{},\"lines\":[{}]}}",
        result.width,
        result.height,
        quote(&result.text()),
        lines
    )
}
fn assert_result(result: &OcrResult, blank: bool, synthetic: bool) -> Result<()> {
    for line in &result.lines {
        if synthetic && !line.text.trim().is_empty() && line.spans.is_empty() {
            return Err("Character positions are missing".into());
        }
        for span in &line.spans {
            if line.text.get(span.range.clone()).is_none()
                || span.corners.iter().any(|p| {
                    p.x < -1.0
                        || p.y < -1.0
                        || p.x > result.width as f32 + 1.0
                        || p.y > result.height as f32 + 1.0
                })
            {
                return Err("Character positions do not map to the original image".into());
            }
        }
        if line.corners.iter().any(|p| {
            p.x < -1.0
                || p.y < -1.0
                || p.x > result.width as f32 + 1.0
                || p.y > result.height as f32 + 1.0
        }) {
            return Err("OCR coordinates are outside the original crop".into());
        }
    }
    if synthetic {
        if blank && !result.lines.is_empty() {
            return Err("Blank fixture produced text".into());
        }
        let compact: String = result
            .text()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        if !blank
            && !["截图文字识别测试", "RustFFI12345", "HelloRapidOCR2026"]
                .iter()
                .all(|s| compact.contains(s))
        {
            return Err(format!("Fixture recognition mismatch: {}", result.text()).into());
        }
        if result.width > 1280 {
            let line = result
                .lines
                .iter()
                .find(|line| line.text.contains("截图文字识别测试"))
                .ok_or("Large fixture lost the Chinese line")?;
            let left = line
                .corners
                .iter()
                .map(|p| p.x)
                .fold(f32::INFINITY, f32::min);
            let right = line
                .corners
                .iter()
                .map(|p| p.x)
                .fold(f32::NEG_INFINITY, f32::max);
            if !(40.0..=60.0).contains(&left) || right - left < 450.0 {
                return Err(
                    "Downscaled detection coordinates did not map back to original crop pixels"
                        .into(),
                );
            }
        }
    }
    Ok(())
}
fn run(args: Args) -> Result<()> {
    let _com = image_io::Apartment::initialize()?;
    let before = resources()?;
    let start = Instant::now();
    let mut engine = RapidOcr::load(&args.assets)?;
    let load_ms = start.elapsed().as_secs_f64() * 1000.0;
    let backend = engine.name();
    let cpu = engine.cpu_info();
    eprintln!("{backend}; {cpu}; load {load_ms:.2} ms");
    // Every operation uses the public trait, not a RapidOCR-specific recognize API.
    let backend_api: &mut dyn OcrBackend = &mut engine;
    let synthetic = args.image.is_none();
    let cases = if let Some(path) = args.image {
        vec![(
            path.to_string_lossy().into_owned(),
            image_io::decode(&path)?,
            false,
        )]
    } else {
        vec![
            (
                "light".into(),
                image_io::fixture(false, false, false)?,
                false,
            ),
            ("dark".into(), image_io::fixture(true, false, false)?, false),
            (
                "small-text".into(),
                image_io::fixture(false, true, false)?,
                false,
            ),
            ("blank".into(), image_io::fixture(false, false, true)?, true),
            ("large-crop".into(), image_io::large_fixture()?, false),
        ]
    };
    let mut reports = Vec::new();
    let mut expected = Vec::new();
    for (name, image, blank) in &cases {
        let started = Instant::now();
        let result = backend_api.recognize(image.view())?;
        let elapsed = started.elapsed().as_secs_f64() * 1000.0;
        assert_result(&result, *blank, synthetic)?;
        eprintln!(
            "{name}: {elapsed:.2} ms; {} lines; {}",
            result.lines.len(),
            result.text().replace('\n', " | ")
        );
        if synthetic {
            if let Some(path) = &args.output {
                let fixtures = path.parent().unwrap_or(Path::new(".")).join("ocr-fixtures");
                std::fs::create_dir_all(&fixtures)?;
                image.save_bmp(&fixtures.join(format!("{name}.bmp")))?;
            }
        }
        reports.push(format!(
            "{{\"name\":{},\"first_ms\":{elapsed},\"result\":{}}}",
            quote(name),
            result_json(&result)
        ));
        expected.push(result.text());
    }
    // Invalid buffers are rejected before FFI; a subsequent valid call must work.
    if backend_api
        .recognize(BgraImage {
            width: 2,
            height: 2,
            pixels: &[0; 4],
        })
        .is_ok()
    {
        return Err("Malformed BGRA was accepted".into());
    }
    for _ in 0..4 {
        let _ = backend_api.recognize(cases[0].1.view())?;
    }
    let warmed = resources()?;
    let mut min_private = warmed.private;
    let mut max_private = warmed.private;
    let mut checkpoints = Vec::new();
    let mut times = Vec::new();
    for i in 0..args.repeat {
        let case = i % cases.len();
        let started = Instant::now();
        let result = backend_api.recognize(cases[case].1.view())?;
        times.push(started.elapsed().as_secs_f64() * 1000.0);
        if result.text() != expected[case] {
            return Err("Repeated recognition changed text".into());
        }
        assert_result(&result, cases[case].2, synthetic)?;
        let sample = resources()?;
        min_private = min_private.min(sample.private);
        max_private = max_private.max(sample.private);
        if (i + 1) % 16 == 0 || i + 1 == args.repeat {
            checkpoints.push(format!(
                "{{\"call\":{},\"private_bytes\":{},\"handles\":{}}}",
                i + 1,
                sample.private,
                sample.handles
            ));
        }
    }
    let after = resources()?;
    if after.handles > warmed.handles + 2 {
        return Err("Kernel handle count grew during repeated recognition".into());
    }
    times.sort_by(f64::total_cmp);
    let owned_probe = backend_api.recognize(cases[0].1.view())?;
    drop(engine);
    // This owned Rust result must survive both engine destruction and DLL unload.
    if owned_probe.text() != expected[0] {
        return Err("Owned result did not survive engine teardown".into());
    }
    drop(owned_probe);
    let unloaded = resources()?;
    let mut reload_samples = Vec::new();
    for _ in 0..args.reload {
        let mut engine = RapidOcr::load(&args.assets)?;
        if engine.recognize(cases[0].1.view())?.text() != expected[0] {
            return Err("Reload changed text".into());
        }
        drop(engine);
        let sample = resources()?;
        if sample.handles > unloaded.handles + 2 {
            return Err("Kernel handle count grew after reload".into());
        }
        reload_samples.push(sample.private.to_string());
    }
    let report=format!("{{\n\"backend\":{},\n\"cpu\":{},\n\"model_load_ms\":{load_ms},\n\"samples\":[{}],\n\"repeat\":{{\"calls\":{},\"min_ms\":{},\"median_ms\":{},\"max_ms\":{},\"private_before_load\":{},\"private_warmed\":{},\"private_min\":{},\"private_max\":{},\"private_after\":{},\"handles_warmed\":{},\"handles_after\":{},\"checkpoints\":[{}]}},\n\"reload\":{{\"cycles\":{},\"private_after_drop\":[{}],\"handles_after_drop\":{}}}\n}}\n",
        quote(backend),quote(&cpu),reports.join(","),args.repeat,times[0],times[times.len()/2],times[times.len()-1],
        before.private,warmed.private,min_private,max_private,after.private,warmed.handles,after.handles,checkpoints.join(","),
        args.reload,reload_samples.join(","),resources()?.handles);
    if let Some(path) = args.output {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, &report)?;
        eprintln!("Report: {}", path.display());
    }
    print!("{report}");
    Ok(())
}
fn main() {
    let result = (|| -> Result<()> {
        let Some(args) = args()? else {
            return Ok(());
        };
        std::thread::Builder::new()
            .name("ocr-worker".into())
            .spawn(move || run(args))?
            .join()
            .map_err(|_| "OCR worker panicked")?
    })();
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
