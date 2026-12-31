use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    Preview,
    Build,
    Test,
    Play,
    Debug,
    Profile,
}
impl Job {
    pub fn message(self) -> &'static str {
        match self {
            Self::Preview => "Loading preview",
            Self::Build => "Building cartridge",
            Self::Test => "Running game tests",
            Self::Play => "Building game",
            Self::Debug => "Building for Probe",
            Self::Profile => "Profiling 120 NTSC frames",
        }
    }
}
pub struct Built {
    pub report: Value,
    pub image: Option<Image>,
    pub details: String,
    pub success: bool,
    pub title: String,
    pub output: PathBuf,
    pub colors: [[u32; 4]; 8],
}
#[derive(Debug)]
pub struct Failure {
    pub title: String,
    pub details: String,
    pub file: Option<String>,
    pub line: Option<u32>,
}
pub type Reply = Result<Built, Failure>;
fn compile(path: &Path, job: Job) -> R<Built> {
    let a = args("build", path);
    let b = project::build(path, &a, &read(path)?)?;
    let output = project::out_path(path, "nes");
    let report = if job == Job::Preview {
        b.report()
    } else {
        b.save(&output)?
    };
    let mut success = true;
    let mut title = match job {
        Job::Preview => "Project ready",
        Job::Play => "Game launched",
        Job::Debug => "Probe launched",
        _ => "Build succeeded",
    }
    .to_owned();
    let mut details = if job == Job::Preview {
        format!("{}   /   F5 to build and play", path.display())
    } else {
        format!("{}", output.display())
    };
    let mut m = Machine::new(&b.image.rom)?;
    let image = match m.frames(32) {
        Ok(()) => Some(Image::rgba(m.rgba())),
        Err(e) => {
            details = format!("Preview stopped. {e}");
            None
        }
    };
    if job == Job::Test {
        let suite = runtime::execute(&args("test", path))?;
        let tests = suite["tests"].as_array().ok_or("expected a test report")?;
        let count: u64 = tests.iter().filter_map(|t| t["checks"].as_u64()).sum();
        success = suite["passed"] == true;
        if success {
            title = format!("{} tests passed   /   {count} checks", tests.len());
            details = tests
                .iter()
                .filter_map(|t| t["name"].as_str())
                .collect::<Vec<_>>()
                .join("   /   ");
        } else if let Some(t) = tests.iter().find(|t| t["passed"] == false) {
            title = format!(
                "Test failed   /   {}",
                t["name"].as_str().unwrap_or("gameplay")
            );
            details = t["failure"]["error"]
                .as_str()
                .unwrap_or("Read the failure details with forge test --json")
                .into();
        } else {
            title = "Tests failed".into();
        }
    }
    if job == Job::Profile {
        let timing = Machine::new(&b.image.rom)?.profile(120, &[])?;
        let v = &timing["ntsc_vblank"];
        let s = &timing["nmi"];
        if s["count"] == 0 {
            title = "No completed NMI in 120 frames".into();
            details =
                "Check the reset code and NMI enable bit. A polled game may run without an NMI."
                    .into();
            success = false;
        } else {
            title = format!(
                "120 frames    /    {} NMIs    /    {} cycles at peak",
                s["count"], s["max"]
            );
            if v.is_object() {
                success = v["passed"] == true;
                details = format!(
                    "{} minimum PPU dots left at return    /    {} late returns    /    {} late video writes",
                    v["min_rti_slack_dots"], v["rti_misses"], v["video_misses"]
                );
            } else {
                details = format!(
                    "{} overruns   /   {} PPU overruns",
                    s["overruns"], s["ppu_overruns"]
                );
            }
        }
    }
    let colors = std::array::from_fn(|group| {
        std::array::from_fn(|pixel| {
            let index = if pixel == 0 { 0 } else { group * 4 + pixel };
            Machine::palette_rgb(m.ppu_peek(0x3f00 + index as u16))
        })
    });
    Ok(Built {
        colors,
        output,
        report,
        image,
        success,
        title,
        details,
    })
}

pub fn run(path: &Path, job: Job) -> Reply {
    compile(path, job).map_err(|e| {
        let d = diagnostic(e.as_ref());
        let line = d["span"]["line"]
            .as_u64()
            .or_else(|| d["line"].as_u64())
            .map(|n| n as u32);
        let file = d["file"].as_str().map(str::to_owned);
        let code = d["code"].as_str().unwrap_or("Error");
        let title = format!(
            "{code}    /    {}",
            d["message"].as_str().unwrap_or("Build failed")
        );
        let details = match (&file, line) {
            (Some(f), Some(n)) => format!("{f}   /   line {n}   /   Click to locate the error"),
            _ => e.to_string(),
        };
        Failure {
            title,
            details,
            file,
            line,
        }
    })
}

pub fn player(path: &Path, debug: bool) -> R<std::process::Child> {
    use std::{
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };
    // Spawn only our own executable, passing paths verbatim without a shell.
    let mut child = Command::new(std::env::current_exe()?);
    child
        .arg(if debug { "debug" } else { "run" })
        .arg(path)
        .arg("--gui")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x08000000); // CREATE_NO_WINDOW hides the console, not the player.
    Ok(child.spawn()?)
}
