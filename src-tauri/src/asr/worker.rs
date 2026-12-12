use crate::error::{AppError, AppResult};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

/// One process per session keeps CUDA DLLs and native initialization failures out of the UI.
pub struct Worker {
    child: Child,
    replies: mpsc::Receiver<String>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Worker {
    pub fn start(dir: &Path, model: &Path) -> AppResult<Self> {
        let mut command = Command::new(dir.join("cuda_worker.exe"));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
            // App-local VC runtime is installed next to the main executable.
            command.env("PATH", std::env::current_exe()?.parent().unwrap());
        }
        let mut child = command
            .arg(model)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let output = BufReader::new(child.stdout.take().unwrap());
        let (tx, replies) = mpsc::channel();
        std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let worker = Self { child, replies };
        if worker.reply(&AtomicBool::new(false))? != "ready-v1" {
            return Err(AppError::Asr("CUDA 组件协议不兼容".into()));
        }
        Ok(worker)
    }

    fn reply(&self, stop: &AtomicBool) -> AppResult<String> {
        let start = Instant::now();
        while !stop.load(Ordering::Acquire) && start.elapsed() < Duration::from_secs(120) {
            match self.replies.recv_timeout(Duration::from_millis(50)) {
                Ok(line) => return Ok(line),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(_) => (),
            }
        }
        Err(AppError::Asr(
            "CUDA 进程退出或超时，请检查驱动、显存或修复组件".into(),
        ))
    }

    pub fn decode(
        &mut self,
        samples: &[f32],
        language: &str,
        prompt: &str,
        stop: &AtomicBool,
    ) -> AppResult<Option<String>> {
        let input = self.child.stdin.as_mut().unwrap();
        let mut header = serde_json::to_vec(&(samples.len(), language, prompt))?;
        header.push(b'\n');
        input.write_all(&header)?;
        input.write_all(bytemuck::cast_slice(samples))?;
        serde_json::from_str::<Result<Option<String>, String>>(&self.reply(stop)?)?
            .map_err(AppError::Asr)
    }
}
