use std::process::Command;

fn git_stdout(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8(out.stdout).ok()?;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn main() {
    for rel in ["HEAD", "logs/HEAD"] {
        if let Some(p) = git_stdout(&["rev-parse", "--git-path", rel]) {
            println!("cargo:rerun-if-changed={p}");
        }
    }
    for path in ["src", "Cargo.toml", "Cargo.lock"] {
        println!("cargo:rerun-if-changed={path}");
    }

    let rev = match git_stdout(&["rev-parse", "--short=12", "HEAD"]) {
        Some(sha) => {
            let dirty = git_stdout(&[
                "status",
                "--porcelain",
                "--",
                "src",
                "Cargo.toml",
                "Cargo.lock",
            ])
            .is_some();
            if dirty { format!("{sha}-dirty") } else { sha }
        }
        None => "unknown".to_string(),
    };
    println!("cargo:rustc-env=POE2LAB_GIT_REV={rev}");
}
