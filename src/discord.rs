use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::sync::mpsc::{self, Sender};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;

enum DiscordCmd {
    Sync {
        enabled: bool,
        client_id: String,
        playing: bool,
        title: String,
        artist: String,
        album: String,
        artwork: String,
    },
}

/// Zero-dependency Discord Rich Presence client over Windows Named Pipes (`\\.\pipe\discord-ipc-0..9`).
/// Displays "Слушает: Звук" (`type: 2`, `name: "Звук"`) with live track, artist, elapsed timer, and album cover!
pub struct DiscordPresence {
    tx: Sender<DiscordCmd>,
}

impl DiscordPresence {
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::channel::<DiscordCmd>();
        std::thread::Builder::new()
            .name("zvuk-discord-rpc".into())
            .spawn(move || {
                let mut pipe: Option<(File, String)> = None;
                let mut track_key = String::new();
                let mut track_started_unix = current_unix_secs();

                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        DiscordCmd::Sync {
                            enabled,
                            client_id,
                            playing,
                            title,
                            artist,
                            album,
                            artwork,
                        } => {
                            let clean_id = client_id.trim();
                            if !enabled || !playing || (title.is_empty() && artist.is_empty()) || clean_id.is_empty() {
                                if let Some((ref mut f, _)) = pipe {
                                    let _ = send_clear_activity(f);
                                }
                                if !enabled {
                                    pipe = None;
                                }
                                continue;
                            }

                            let new_key = format!("{artist}\u{0}{title}");
                            if new_key != track_key {
                                track_key = new_key;
                                track_started_unix = current_unix_secs();
                            }

                            let needs_connect = match pipe {
                                Some((_, ref active_id)) => active_id != clean_id,
                                None => true,
                            };

                            if needs_connect {
                                pipe = connect_and_handshake(clean_id).map(|f| (f, clean_id.to_string()));
                            }

                            if let Some((ref mut f, _)) = pipe {
                                if send_listening_activity(
                                    f,
                                    &title,
                                    &artist,
                                    &album,
                                    &artwork,
                                    track_started_unix,
                                )
                                .is_err()
                                {
                                    pipe = None;
                                }
                            }
                        }
                    }
                }
            })
            .ok();

        Self { tx }
    }

    pub fn update(
        &self,
        enabled: bool,
        client_id: &str,
        playing: bool,
        title: &str,
        artist: &str,
        album: &str,
        artwork: &str,
    ) {
        let _ = self.tx.send(DiscordCmd::Sync {
            enabled,
            client_id: client_id.to_string(),
            playing,
            title: title.to_string(),
            artist: artist.to_string(),
            album: album.to_string(),
            artwork: artwork.to_string(),
        });
    }
}

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn connect_and_handshake(client_id: &str) -> Option<File> {
    for idx in 0..10 {
        let pipe_path = format!(r"\\.\pipe\discord-ipc-{idx}");
        if let Ok(mut file) = OpenOptions::new().read(true).write(true).open(&pipe_path) {
            let handshake = json!({
                "v": 1,
                "client_id": client_id,
            });
            if write_ipc_frame(&mut file, 0, &handshake.to_string()).is_ok() {
                if let Ok((op, reply)) = read_ipc_frame(&mut file) {
                    // op == 1 is FRAME ("READY"), op == 2 is CLOSE ("Invalid Client ID")
                    if op == 1 && !reply.contains("\"code\":4000") {
                        return Some(file);
                    }
                }
            }
        }
    }
    None
}

fn send_listening_activity(
    file: &mut File,
    title: &str,
    artist: &str,
    album: &str,
    artwork: &str,
    start_ts: u64,
) -> std::io::Result<()> {
    let details_str = if title.is_empty() { "Звук" } else { title };
    let state_str = if artist.is_empty() {
        "Слушает в Звуке"
    } else {
        artist
    };
    let large_image = if artwork.starts_with("https://") {
        artwork
    } else {
        "notes"
    };
    let large_text = if album.is_empty() {
        "Звук (zvuk.com)"
    } else {
        album
    };

    let payload = json!({
        "cmd": "SET_ACTIVITY",
        "args": {
            "pid": std::process::id(),
            "activity": {
                "type": 2,
                "name": "Звук",
                "status_display_type": 1,
                "details": details_str,
                "state": state_str,
                "timestamps": {
                    "start": start_ts
                },
                "assets": {
                    "large_image": large_image,
                    "large_text": large_text
                }
            }
        },
        "nonce": format!("zvuk-{}", current_unix_secs()),
    });
    write_ipc_frame(file, 1, &payload.to_string())?;
    let _ = read_ipc_frame(file)?;
    Ok(())
}

fn send_clear_activity(file: &mut File) -> std::io::Result<()> {
    let payload = json!({
        "cmd": "SET_ACTIVITY",
        "args": {
            "pid": std::process::id(),
            "activity": null
        },
        "nonce": format!("zvuk-clear-{}", current_unix_secs()),
    });
    write_ipc_frame(file, 1, &payload.to_string())?;
    let _ = read_ipc_frame(file)?;
    Ok(())
}

fn write_ipc_frame(file: &mut File, opcode: u32, json_body: &str) -> std::io::Result<()> {
    let bytes = json_body.as_bytes();
    let mut header = [0u8; 8];
    header[0..4].copy_from_slice(&opcode.to_le_bytes());
    header[4..8].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
    file.write_all(&header)?;
    file.write_all(bytes)?;
    file.flush()
}

fn read_ipc_frame(file: &mut File) -> std::io::Result<(u32, String)> {
    let mut header = [0u8; 8];
    file.read_exact(&mut header)?;
    let op = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if len > 0 && len <= 65536 {
        let mut buf = vec![0u8; len];
        file.read_exact(&mut buf)?;
        Ok((op, String::from_utf8_lossy(&buf).into_owned()))
    } else {
        Ok((op, String::new()))
    }
}
