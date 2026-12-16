//! Embedded loopback (`127.0.0.1`) HTTP server hosting the Web GUI Studio.
//!
//! Zero external web-framework dependencies: runs directly on `tokio::net::TcpListener`,
//! dispatching typed [`UiCommand`]s to [`SessionController`] and serving immutable binary PNG/mesh assets.

use std::{net::SocketAddr, process::Command, sync::Arc};

use serde::Serialize;
use tokio::{
	io::{AsyncReadExt, AsyncWriteExt},
	net::{TcpListener, TcpStream},
	sync::Notify,
};

use crate::{
	lib_error::Error,
	session::{SessionController, UiCommand, serialize_layer_mesh_json},
};

const GUI_HTML: &str = include_str!("gui_page.html");
const MAX_REQUEST_BYTES: usize = 256 * 1024;

/// Configuration for launching the local Web GUI server.
#[derive(Debug, Clone, Copy)]
pub struct GuiServerOptions {
	/// Loopback TCP port (`0` selects an ephemeral free OS port automatically).
	pub port: u16,
	/// Whether to automatically open the user's default browser on startup.
	pub open_browser: bool,
}

impl Default for GuiServerOptions {
	fn default() -> Self {
		Self {
			port: 0,
			open_browser: true,
		}
	}
}

#[derive(Serialize)]
struct ApiErrorBody {
	error: String,
}

/// Starts the local Web GUI studio on `127.0.0.1` and serves requests until shut down from the UI or `Ctrl+C`.
///
/// # Errors
///
/// Returns [`Error::IOError`] if binding the loopback TCP socket fails.
pub async fn run_gui_server(options: GuiServerOptions) -> Result<(), Error> {
	let bind_addr = SocketAddr::from(([127, 0, 0, 1], options.port));
	let listener = TcpListener::bind(bind_addr).await?;
	let local_addr = listener.local_addr()?;
	let url = format!("http://{local_addr}/");

	println!("<< Cities Heightfield from GSI — Web Studio v{} >>", env!("CARGO_PKG_VERSION"));
	println!("  : Listening on {url}");
	println!("  : Press Ctrl+C (or click Shutdown in the UI) to exit.");

	if options.open_browser {
		open_url_in_browser(&url);
	}

	let session = SessionController::new();
	let shutdown = Arc::new(Notify::new());

	loop {
		tokio::select! {
			() = shutdown.notified() => {
				println!("  : Shutting down Web Studio.");
				break;
			}
			accept_res = listener.accept() => {
				let (stream, _) = accept_res?;
				let session_clone = session.clone();
				let shutdown_clone = Arc::clone(&shutdown);
				tokio::spawn(async move {
					let _ = handle_connection(stream, session_clone, shutdown_clone).await;
				});
			}
		}
	}

	Ok(())
}

async fn handle_connection(mut stream: TcpStream, session: SessionController, shutdown: Arc<Notify>) -> Result<(), Error> {
	let Some(req) = read_http_request(&mut stream).await? else {
		return Ok(());
	};

	let path = req.path.split('?').next().unwrap_or(&req.path);

	match (req.method.as_str(), path) {
		("GET", "/" | "/index.html") => {
			write_http_response(&mut stream, "200 OK", "text/html; charset=utf-8", None, GUI_HTML.as_bytes()).await?;
		}
		("GET", "/api/state") => {
			let vm = session.view_model();
			let body = serde_json::to_vec(&vm).unwrap_or_else(|_| b"{}".to_vec());
			write_http_response(&mut stream, "200 OK", "application/json; charset=utf-8", None, &body).await?;
		}
		("POST", "/api/command") => match serde_json::from_slice::<UiCommand>(&req.body) {
			Ok(cmd) => match session.apply(cmd).await {
				Ok(vm) => {
					let body = serde_json::to_vec(&vm).unwrap_or_else(|_| b"{}".to_vec());
					write_http_response(&mut stream, "200 OK", "application/json; charset=utf-8", None, &body).await?;
				}
				Err(err) => {
					let body = serde_json::to_vec(&ApiErrorBody { error: err.to_string() }).unwrap_or_default();
					write_http_response(&mut stream, "400 Bad Request", "application/json; charset=utf-8", None, &body).await?;
				}
			},
			Err(err) => {
				let body = serde_json::to_vec(&ApiErrorBody {
					error: format!("invalid UiCommand JSON: {err}"),
				})
				.unwrap_or_default();
				write_http_response(&mut stream, "400 Bad Request", "application/json; charset=utf-8", None, &body).await?;
			}
		},
		("POST", "/api/shutdown") => {
			write_http_response(&mut stream, "200 OK", "application/json; charset=utf-8", None, br#"{"ok":true}"#).await?;
			shutdown.notify_one();
		}
		("GET", asset_path) if asset_path.starts_with("/assets/") => {
			serve_asset(&mut stream, &session, asset_path).await?;
		}
		_ => {
			write_http_response(&mut stream, "404 Not Found", "text/plain; charset=utf-8", None, b"Not Found").await?;
		}
	}
	Ok(())
}

async fn serve_asset(stream: &mut TcpStream, session: &SessionController, path: &str) -> Result<(), Error> {
	// Format: `/assets/{gen_id}/{slug}/{kind}`
	let mut segs = path.trim_start_matches("/assets/").split('/');
	let (Some(id_str), Some(slug), Some(kind), None) = (segs.next(), segs.next(), segs.next(), segs.next()) else {
		return write_http_response(stream, "404 Not Found", "text/plain; charset=utf-8", None, b"Not Found").await;
	};
	let Ok(gen_id) = id_str.parse::<u64>() else {
		return write_http_response(stream, "404 Not Found", "text/plain; charset=utf-8", None, b"Not Found").await;
	};

	match kind {
		"preview.png" => {
			let Some(layer) = session.find_asset_layer(gen_id, slug) else {
				return write_http_response(stream, "404 Not Found", "text/plain; charset=utf-8", None, b"Not Found").await;
			};
			write_http_response(
				stream,
				"200 OK",
				"image/png",
				Some("Cache-Control: public, max-age=31536000, immutable\r\n"),
				&layer.preview_png_bytes,
			)
			.await
		}
		"heightmap.png" => {
			let Some((filename, layer)) = session.find_download_layer(gen_id, slug) else {
				return write_http_response(stream, "404 Not Found", "text/plain; charset=utf-8", None, b"Not Found").await;
			};
			let disp = format!("Content-Disposition: attachment; filename=\"{filename}\"\r\n");
			write_http_response(stream, "200 OK", "image/png", Some(&disp), &layer.png_16bit_bytes).await
		}
		"mesh.json" => {
			let Some(layer) = session.find_asset_layer(gen_id, slug) else {
				return write_http_response(stream, "404 Not Found", "text/plain; charset=utf-8", None, b"Not Found").await;
			};
			let json = serialize_layer_mesh_json(&layer);
			write_http_response(
				stream,
				"200 OK",
				"application/json; charset=utf-8",
				Some("Cache-Control: public, max-age=31536000, immutable\r\n"),
				json.as_bytes(),
			)
			.await
		}
		_ => write_http_response(stream, "404 Not Found", "text/plain; charset=utf-8", None, b"Not Found").await,
	}
}

struct ParsedRequest {
	method: String,
	path: String,
	body: Vec<u8>,
}

async fn read_http_request(stream: &mut TcpStream) -> Result<Option<ParsedRequest>, Error> {
	let mut buf = Vec::with_capacity(4096);
	let mut temp = [0u8; 4096];
	let header_end: usize;

	loop {
		let n = stream.read(&mut temp).await?;
		if n == 0 {
			return Ok(None);
		}
		buf.extend_from_slice(&temp[..n]);
		if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
			header_end = pos + 4;
			break;
		}
		if buf.len() > MAX_REQUEST_BYTES {
			return Ok(None);
		}
	}

	let header_str = std::str::from_utf8(&buf[..header_end]).unwrap_or("");
	let mut lines = header_str.lines();
	let Some(request_line) = lines.next() else {
		return Ok(None);
	};
	let mut parts = request_line.split_whitespace();
	let method = parts.next().unwrap_or("").to_owned();
	let path = parts.next().unwrap_or("/").to_owned();

	let mut content_length = 0usize;
	for line in lines {
		if let Some((name, val)) = line.split_once(':')
			&& name.trim().eq_ignore_ascii_case("content-length")
		{
			content_length = val.trim().parse::<usize>().unwrap_or(0).min(MAX_REQUEST_BYTES);
		}
	}

	let total_needed = header_end + content_length;
	while buf.len() < total_needed {
		let n = stream.read(&mut temp).await?;
		if n == 0 {
			break;
		}
		buf.extend_from_slice(&temp[..n]);
	}

	let body_end = total_needed.min(buf.len());
	let body = buf[header_end..body_end].to_vec();
	Ok(Some(ParsedRequest { method, path, body }))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
	haystack.windows(needle.len()).position(|window| window == needle)
}

async fn write_http_response(
	stream: &mut TcpStream,
	status: &str,
	content_type: &str,
	extra_headers: Option<&str>,
	body: &[u8],
) -> Result<(), Error> {
	let extra = extra_headers.unwrap_or("");
	let header = format!(
		"HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n",
		body.len()
	);
	stream.write_all(header.as_bytes()).await?;
	stream.write_all(body).await?;
	stream.flush().await?;
	Ok(())
}

fn open_url_in_browser(url: &str) {
	#[cfg(target_os = "windows")]
	{
		let _ = Command::new("cmd").args(["/C", "start", "", url]).spawn();
	}
	#[cfg(target_os = "macos")]
	{
		let _ = Command::new("open").arg(url).spawn();
	}
	#[cfg(not(any(target_os = "windows", target_os = "macos")))]
	{
		let _ = Command::new("xdg-open").arg(url).spawn();
	}
}
