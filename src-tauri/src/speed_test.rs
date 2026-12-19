use crate::{
    asr::models::{build_download_client, preset_model_catalog, resolve_model_download_urls},
    config::ModelDownloadNetworkConfig,
    error::{AppError, AppResult},
    releases::Network,
};
use reqwest::{header, Client, StatusCode};
use std::time::Duration;
use tokio::time::{timeout, Instant};

const SAMPLE_BYTES: usize = 2 * 1024 * 1024;
// 固定已发布的资产，开发版和预发布版也能测速。
const RELEASE_ASSET: &str = "releases/download/v0.1.2/KotobaLive_0.1.2_x64-portable.zip";

#[derive(Debug, Clone, serde::Serialize)]
pub struct SpeedTestResult {
    ok: bool,
    latency_ms: Option<u64>,
    bytes_per_sec: Option<u64>,
    resolved_host: Option<String>,
    message: Option<String>,
}

#[tauri::command]
pub async fn github_speed_test(network: Network) -> AppResult<SpeedTestResult> {
    let (client, url) = network.resolve(RELEASE_ASSET)?;
    measure(client, url).await
}

#[tauri::command]
pub async fn asr_model_source_speed_test(
    input: ModelDownloadNetworkConfig,
) -> AppResult<SpeedTestResult> {
    let spec = preset_model_catalog()
        .iter()
        .min_by_key(|model| model.expected_size_bytes)
        .ok_or_else(|| AppError::Asr("没有可测速的预设模型".into()))?;
    // 只测首选源，不能将备用源的速度归给当前配置。
    let url = resolve_model_download_urls(spec, &input)?
        .into_iter()
        .next()
        .ok_or_else(|| AppError::Asr("没有可用的模型下载地址".into()))?;
    measure(build_download_client(&input)?, url).await
}

async fn measure(client: Client, url: String) -> AppResult<SpeedTestResult> {
    let request = client
        .get(url)
        .header(header::RANGE, format!("bytes=0-{}", SAMPLE_BYTES - 1));
    let start = Instant::now();
    let mut response = timeout(Duration::from_secs(10), request.send())
        .await
        .map_err(|_| AppError::Asr("测速连接超时".into()))?
        .map_err(|_| AppError::Asr("测速连接失败，请检查下载源和代理设置".into()))?;
    let latency_ms = start.elapsed().as_millis() as u64;
    let status = response.status();
    if !matches!(status, StatusCode::OK | StatusCode::PARTIAL_CONTENT) {
        return Err(AppError::Asr(format!(
            "测速请求失败，HTTP {}",
            status.as_u16()
        )));
    }
    let html_error = || AppError::Asr("下载源返回了网页，请检查镜像地址".into());
    if response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .eq_ignore_ascii_case("text/html")
        })
    {
        return Err(html_error());
    }

    let mut bytes = 0;
    let mut prefix = Vec::with_capacity(128);
    let body_start = Instant::now();
    // 服务器可能忽略 Range。到达采样时限后保留已收到的数据。
    let sample = timeout(Duration::from_secs(5), async {
        while bytes < SAMPLE_BYTES {
            let Some(chunk) = response.chunk().await? else {
                break;
            };
            let len = chunk.len().min(SAMPLE_BYTES - bytes);
            prefix.extend_from_slice(&chunk[..len.min(128 - prefix.len())]);
            bytes += len;
        }
        Ok::<_, reqwest::Error>(())
    })
    .await;
    let elapsed = body_start.elapsed();
    if matches!(sample, Ok(Err(_))) || bytes == 0 {
        return Err(AppError::Asr("测速未收到有效数据或下载中断".into()));
    }
    // 部分镜像的拦截页没有正确标注 Content-Type。
    let prefix = String::from_utf8_lossy(&prefix).to_ascii_lowercase();
    let prefix = prefix.trim_start_matches('\u{feff}').trim_start();
    if prefix.starts_with("<!doctype html") || prefix.starts_with("<html") {
        return Err(html_error());
    }
    Ok(SpeedTestResult {
        ok: true,
        latency_ms: Some(latency_ms),
        bytes_per_sec: Some((bytes as f64 / elapsed.as_secs_f64().max(0.001)) as u64),
        resolved_host: response.url().host_str().map(str::to_owned),
        message: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    async fn serve(
        reply: &'static str,
        body: Vec<u8>,
    ) -> (String, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/mirror", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut request = String::new();
            while reader.read_line(&mut request).await.unwrap() > 0
                && !request.ends_with("\r\n\r\n")
            {}
            socket.write_all(reply.as_bytes()).await.unwrap();
            socket.write_all(&body).await.unwrap();
            request
        });
        (base, task)
    }

    #[tokio::test]
    async fn github_stops_at_limit_when_range_ignored() -> AppResult<()> {
        // 声明更长的文件并提前断开。继续读会触发响应体错误。
        let (base, task) = serve(
            "HTTP/1.1 200 OK\r\nContent-Length: 9999999\r\n\r\n",
            vec![1; SAMPLE_BYTES],
        )
        .await;
        let result = github_speed_test(Network::Mirror(base)).await?;
        let request = task.await.unwrap();
        assert!(request.starts_with("GET /mirror/https://github.com/"));
        assert!(request
            .to_ascii_lowercase()
            .contains("range: bytes=0-2097151"));
        assert!(result.ok && result.latency_ms.is_some() && result.bytes_per_sec > Some(0));
        Ok(())
    }

    #[tokio::test]
    async fn model_uses_draft_and_returns_only_final_host() -> AppResult<()> {
        let (base, task) = serve(
            "HTTP/1.1 206 Partial Content\r\nContent-Length: 4\r\n\r\n",
            b"lmgg".to_vec(),
        )
        .await;
        let input = serde_json::from_value(serde_json::json!({
            "mirror_mode": "custom", "custom_mirror_url": format!("{base}?token=private"),
            "proxy_mode": "none"
        }))?;
        let result = asr_model_source_speed_test(input).await?;
        assert!(task.await.unwrap().contains(".bin?token=private "));
        assert_eq!(result.resolved_host.as_deref(), Some("127.0.0.1"));
        Ok(())
    }

    #[tokio::test]
    async fn rejects_intercept_pages_and_http_errors() {
        for (headers, body) in [
            (
                "HTTP/1.1 200 OK\r\nContent-Type: Text/HTML; charset=utf-8\r\n\r\n",
                "blocked",
            ),
            ("HTTP/1.1 200 OK\r\n\r\n", " <!DOCTYPE html>"),
            ("HTTP/1.1 403 Forbidden\r\n\r\n", "denied"),
            ("HTTP/1.1 200 OK\r\n\r\n", ""),
        ] {
            let (base, task) = serve(headers, body.as_bytes().to_vec()).await;
            assert!(github_speed_test(Network::Mirror(base)).await.is_err());
            task.await.unwrap();
        }
    }
}
