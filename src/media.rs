//! ffmpeg / ffprobe helpers: duration, thumbnails, filmstrips, keyframes and trimming.

use crate::config::{TrimSettings, cache_dir};
use serde::{Deserialize, Serialize};
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// Files Rewind itself wrote; the folder watcher leaves these alone.
pub fn own_outputs() -> &'static std::sync::Mutex<std::collections::HashSet<PathBuf>> {
    static S: OnceLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

fn cache_key(path: &Path, extra: &str) -> String {
    let md = std::fs::metadata(path).ok();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    md.as_ref().map(|m| m.len()).hash(&mut h);
    md.and_then(|m| m.modified().ok()).hash(&mut h);
    extra.hash(&mut h);
    format!("{:016x}", h.finish())
}

pub fn duration(path: &Path) -> Option<f64> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format=duration", "-of", "default=nw=1:nk=1"])
        .arg(path)
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProbeInfo {
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub vcodec: String,
    pub audio_tracks: u32,
}

pub fn probe(path: &Path) -> Result<ProbeInfo, String> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format=duration:stream=codec_type,codec_name,width,height,avg_frame_rate", "-of", "json"])
        .arg(path)
        .output()
        .map_err(|e| format!("ffprobe not available: {e}"))?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    let mut info = ProbeInfo {
        duration: v["format"]["duration"].as_str().and_then(|s| s.parse().ok()).unwrap_or(0.0),
        ..Default::default()
    };
    for s in v["streams"].as_array().into_iter().flatten() {
        match s["codec_type"].as_str() {
            Some("video") if info.vcodec.is_empty() => {
                info.vcodec = s["codec_name"].as_str().unwrap_or("").into();
                info.width = s["width"].as_u64().unwrap_or(0) as u32;
                info.height = s["height"].as_u64().unwrap_or(0) as u32;
                if let Some((a, b)) = s["avg_frame_rate"].as_str().and_then(|r| r.split_once('/')) {
                    let (a, b): (f64, f64) = (a.parse().unwrap_or(0.0), b.parse().unwrap_or(1.0));
                    if b > 0.0 {
                        info.fps = a / b;
                    }
                }
            }
            Some("audio") => info.audio_tracks += 1,
            _ => {}
        }
    }
    Ok(info)
}

/// Returns a cached JPEG thumbnail, generating it if needed.
pub fn thumbnail(path: &Path, dur: Option<f64>) -> Result<PathBuf, String> {
    let dir = cache_dir().join("thumbs");
    let _ = std::fs::create_dir_all(&dir);
    let out = dir.join(format!("{}.jpg", cache_key(path, "thumb")));
    if out.exists() {
        return Ok(out);
    }
    let at = dur.map(|d| (d * 0.25).min(3.0)).unwrap_or(1.0);
    let tmp = out.with_extension("tmp.jpg");
    let st = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-ss", &format!("{at:.2}")])
        .arg("-i")
        .arg(path)
        .args(["-frames:v", "1", "-vf", "scale=480:-2", "-q:v", "4"])
        .arg(&tmp)
        .stdin(Stdio::null())
        .status()
        .map_err(|e| format!("ffmpeg not available: {e}"))?;
    if !st.success() || !tmp.exists() {
        return Err("thumbnail failed".into());
    }
    std::fs::rename(&tmp, &out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// A horizontal strip of `n` frames spread over the clip, for the trim timeline.
pub fn filmstrip(path: &Path, dur: f64, n: usize) -> Result<PathBuf, String> {
    let dir = cache_dir().join("strips");
    let _ = std::fs::create_dir_all(&dir);
    let out = dir.join(format!("{}.jpg", cache_key(path, &format!("strip{n}"))));
    if out.exists() {
        return Ok(out);
    }
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-y"]);
    for i in 0..n {
        let t = dur * (i as f64 + 0.5) / n as f64;
        cmd.args(["-ss", &format!("{t:.3}")]).arg("-i").arg(path);
    }
    let mut fc = String::new();
    for i in 0..n {
        fc.push_str(&format!("[{i}:v:0]trim=end_frame=1,scale=-2:90,setsar=1[f{i}];"));
    }
    for i in 0..n {
        fc.push_str(&format!("[f{i}]"));
    }
    fc.push_str(&format!("hstack=inputs={n}[out]"));
    let tmp = out.with_extension("tmp.jpg");
    let st = cmd
        .args(["-filter_complex", &fc, "-map", "[out]", "-frames:v", "1", "-q:v", "5"])
        .arg(&tmp)
        .stdin(Stdio::null())
        .status()
        .map_err(|e| e.to_string())?;
    if !st.success() {
        return Err("filmstrip failed".into());
    }
    std::fs::rename(&tmp, &out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Keyframe timestamps (reads packet flags only, no decoding).
pub fn keyframes(path: &Path) -> Vec<f64> {
    let Ok(out) = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "packet=pts_time,flags", "-of", "csv=p=0"])
        .arg(path)
        .output()
    else {
        return vec![];
    };
    let mut v: Vec<f64> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let (t, f) = l.split_once(',')?;
            f.contains('K').then(|| t.parse().ok()).flatten()
        })
        .collect();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v
}

fn ffmpeg_encoders() -> &'static String {
    static E: OnceLock<String> = OnceLock::new();
    E.get_or_init(|| {
        Command::new("ffmpeg")
            .args(["-hide_banner", "-encoders"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    })
}

fn has_encoder(name: &str) -> bool {
    ffmpeg_encoders().split_whitespace().any(|w| w == name)
}

pub fn render_node(s: &TrimSettings) -> Option<String> {
    if !s.vaapi_device.trim().is_empty() {
        return Some(s.vaapi_device.trim().to_string());
    }
    let mut nodes: Vec<String> = std::fs::read_dir("/dev/dri")
        .ok()?
        .flatten()
        .map(|e| e.path().to_string_lossy().into_owned())
        .filter(|p| p.contains("renderD"))
        .collect();
    nodes.sort();
    nodes.into_iter().next()
}

/// Encoders to try in order for precise trims.
fn encoder_chain(s: &TrimSettings) -> Vec<&'static str> {
    let nvidia = Path::new("/proc/driver/nvidia").exists();
    let mut v = vec![];
    match s.encoder.as_str() {
        "nvenc" => v.push("nvenc"),
        "vaapi" => v.push("vaapi"),
        "x264" => {}
        _ => {
            if nvidia && has_encoder("h264_nvenc") {
                v.push("nvenc");
            }
            if !nvidia && has_encoder("h264_vaapi") && render_node(s).is_some() {
                v.push("vaapi");
            }
        }
    }
    v.push("x264");
    v
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TrimJob {
    pub path: String,
    pub start: f64,
    pub end: f64,
    /// precise | fast
    pub mode: String,
    /// Output name without extension; empty = "<name> (start - end)"
    pub name: String,
    /// keep | trash
    pub after_trim: String,
}

pub fn fmt_time(t: f64) -> String {
    let t = t.max(0.0);
    let m = (t / 60.0).floor() as u64;
    let s = t - (m as f64) * 60.0;
    format!("{m}:{s:04.1}")
}

fn trim_args(job: &TrimJob, s: &TrimSettings, encoder: &str, out: &Path) -> Vec<String> {
    let dur = (job.end - job.start).max(0.05);
    let mut a: Vec<String> = vec!["-hide_banner".into(), "-y".into(), "-nostats".into(), "-progress".into(), "pipe:1".into()];
    if job.mode != "fast" && encoder == "vaapi" {
        if let Some(dev) = render_node(s) {
            a.extend(["-vaapi_device".into(), dev]);
        }
    }
    a.extend(["-ss".into(), format!("{:.3}", job.start), "-i".into(), job.path.clone(), "-t".into(), format!("{dur:.3}")]);
    let q = s.quality.to_string();
    if job.mode == "fast" {
        a.extend(["-map".into(), "0".into(), "-c".into(), "copy".into(), "-avoid_negative_ts".into(), "make_zero".into()]);
    } else {
        a.extend(["-map".into(), "0:v:0".into(), "-map".into(), "0:a?".into()]);
        match encoder {
            "vaapi" => a.extend(["-vf".into(), "format=nv12,hwupload".into(), "-c:v".into(), "h264_vaapi".into(), "-qp".into(), q]),
            "nvenc" => a.extend(["-c:v".into(), "h264_nvenc".into(), "-preset".into(), "p5".into(), "-rc".into(), "vbr".into(), "-cq".into(), q, "-b:v".into(), "0".into(), "-pix_fmt".into(), "yuv420p".into()]),
            _ => a.extend(["-c:v".into(), "libx264".into(), "-preset".into(), "veryfast".into(), "-crf".into(), q, "-pix_fmt".into(), "yuv420p".into()]),
        }
        a.extend(["-c:a".into(), "aac".into(), "-b:a".into(), "192k".into()]);
    }
    let ext = out.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    if ext == "mp4" || ext == "mov" || ext == "m4v" {
        a.extend(["-movflags".into(), "+faststart".into()]);
    }
    a.push(out.to_string_lossy().into_owned());
    a
}

/// Runs a trim, calling `progress(0..1)`. Returns the output path.
pub fn trim(job: &TrimJob, s: &TrimSettings, progress: impl Fn(f64)) -> Result<PathBuf, String> {
    let src = Path::new(&job.path);
    if !(job.end > job.start) {
        return Err("End must be after start".into());
    }
    let dir = src.parent().ok_or("bad path")?;
    let stem = src.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let ext = src.extension().unwrap_or_default().to_string_lossy().into_owned();
    let out_stem = if job.name.trim().is_empty() {
        format!("{stem} ({} - {})", fmt_time(job.start), fmt_time(job.end))
    } else {
        job.name.trim().replace('/', "-")
    };
    let out = crate::library::unique_path(dir, &out_stem, &ext);
    let dur = (job.end - job.start).max(0.05);

    let encoders = if job.mode == "fast" { vec!["copy"] } else { encoder_chain(s) };
    let mut last_err = String::new();
    for enc in encoders {
        let tmp = dir.join(format!(".{}.gsr-rewind-part.{ext}", out.file_stem().unwrap().to_string_lossy()));
        let args = trim_args(job, s, enc, &tmp);
        let mut child = Command::new("ffmpeg")
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("ffmpeg not available: {e}"))?;
        let stderr = child.stderr.take().unwrap();
        let err_thread = std::thread::spawn(move || {
            let mut lines: Vec<String> = BufReader::new(stderr).lines().map_while(Result::ok).collect();
            let n = lines.len();
            lines.drain(..n.saturating_sub(4));
            lines.join("\n")
        });
        for line in BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok) {
            if let Some(v) = line.strip_prefix("out_time_us=").or_else(|| line.strip_prefix("out_time_ms=")) {
                if let Ok(us) = v.trim().parse::<f64>() {
                    progress((us / 1e6 / dur).clamp(0.0, 1.0));
                }
            }
        }
        let st = child.wait().map_err(|e| e.to_string())?;
        let err = err_thread.join().unwrap_or_default();
        if st.success() && tmp.exists() {
            own_outputs().lock().unwrap().insert(out.clone());
            std::fs::rename(&tmp, &out).map_err(|e| e.to_string())?;
            progress(1.0);
            return Ok(out);
        }
        let _ = std::fs::remove_file(&tmp);
        last_err = format!("{enc}: {err}");
    }
    Err(format!("Trim failed. {last_err}"))
}
