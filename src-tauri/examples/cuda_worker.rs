use kotobalive_lib::asr::{
    backend,
    local_whisper::{optimal_whisper_threads, Decoder},
};
use std::io::{self, BufRead, Read, Write};
use std::sync::{atomic::AtomicBool, Arc};
use whisper_rs::{whisper_rs_sys as sys, WhisperContext, WhisperContextParameters};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    backend::install_whisper_logging();
    let probe = backend::BackendProbe::detect();
    // ggml may silently use CPU when the CUDA device cannot be registered.
    if !probe.cuda_runtime_available
        || unsafe {
            sys::ggml_backend_dev_by_type(sys::ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_GPU)
                .is_null()
        }
    {
        return Err("CUDA device unavailable".into());
    }
    let model = std::env::args().nth(1).ok_or("missing model")?;
    if model == "--probe" {
        println!("ready-v1");
        return Ok(());
    }
    let mut params = WhisperContextParameters::new();
    params.use_gpu(true).gpu_device(0).flash_attn(false);
    let ctx = WhisperContext::new_with_params(&model, params)?;
    let state = ctx.create_state()?;
    let mut decoder = Decoder::new(ctx, state);
    let stop = Arc::new(AtomicBool::new(false));
    let threads = optimal_whisper_threads(true);
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    writeln!(output, "ready-v1")?;
    output.flush()?;
    let mut header = String::new();
    let mut samples = Vec::<f32>::new();
    loop {
        header.clear();
        if input.read_line(&mut header)? == 0 {
            break;
        }
        let (count, lang, prompt): (usize, String, String) = serde_json::from_str(&header)?;
        samples.resize(count, 0.);
        input.read_exact(bytemuck::cast_slice_mut(&mut samples))?;
        let result = decoder
            .decode(&samples, &lang, threads, prompt, &stop)
            .map_err(|e| e.to_string());
        writeln!(output, "{}", serde_json::to_string(&result)?)?;
        output.flush()?;
    }
    Ok(())
}
