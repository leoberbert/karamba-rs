//! Where niri's windows are, for intellihide docks: its IPC event stream
//! (`$NIRI_SOCKET`, one JSON event per line) read on a thread that wakes the loop on
//! every change. niri reports positions only for floating windows; tiled ones fill the
//! height of their workspace, so any of them covers a bottom dock.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};

use calloop::LoopHandle;
use calloop::channel::{self, Event as ChannelEvent};
use serde_json::Value;

use super::App;

#[derive(Default)]
struct State {
    /// Workspace id: output name, active on it.
    workspaces: HashMap<u64, (String, bool)>,
    windows: HashMap<u64, Window>,
}

struct Window {
    workspace: Option<u64>,
    /// Tile rectangle in the workspace view for floating windows; `None` when tiled.
    floating: Option<(f64, f64, f64, f64)>,
}

pub struct Niri {
    state: Arc<Mutex<State>>,
}

impl Niri {
    /// Connects when running under niri; every change calls `App::windows_changed`.
    pub fn start(handle: &LoopHandle<'static, App>) -> Option<Niri> {
        let path = std::env::var_os("NIRI_SOCKET")?;
        let mut stream = UnixStream::connect(path).ok()?;
        stream.write_all(b"\"EventStream\"\n").ok()?;
        let (tx, rx) = channel::channel::<()>();
        handle
            .insert_source(rx, |event, _, app: &mut App| {
                if let ChannelEvent::Msg(()) = event {
                    app.windows_changed();
                }
            })
            .ok()?;
        let state = Arc::new(Mutex::new(State::default()));
        let shared = Arc::clone(&state);
        std::thread::Builder::new()
            .name("niri-ipc".into())
            .spawn(move || {
                // The first line answers the request; events follow.
                for line in BufReader::new(stream).lines().skip(1) {
                    let Ok(line) = line else { break };
                    let Ok(event) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    let changed = shared.lock().is_ok_and(|mut s| s.apply(&event));
                    if changed && tx.send(()).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Niri { state })
    }

    /// Whether a window on the active workspace of `output` (any output when unknown)
    /// covers `area`, in output-local logical coordinates.
    pub fn covered(&self, output: Option<&str>, area: (f64, f64, f64, f64)) -> bool {
        let Ok(s) = self.state.lock() else {
            return false;
        };
        s.windows.values().any(|w| {
            let shown = w
                .workspace
                .and_then(|id| s.workspaces.get(&id))
                .is_some_and(|(o, active)| *active && output.is_none_or(|name| name == o));
            shown && w.floating.is_none_or(|r| overlaps(r, area))
        })
    }
}

fn overlaps(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> bool {
    a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
}

impl State {
    /// Applies one event; whether anything that matters changed.
    fn apply(&mut self, event: &Value) -> bool {
        let Some((kind, body)) = event.as_object().and_then(|o| o.iter().next()) else {
            return false;
        };
        match kind.as_str() {
            "WorkspacesChanged" => {
                self.workspaces = body["workspaces"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|w| {
                        let output = w["output"].as_str().unwrap_or_default().to_string();
                        Some((w["id"].as_u64()?, (output, w["is_active"].as_bool()?)))
                    })
                    .collect();
            }
            "WorkspaceActivated" => {
                let Some(id) = body["id"].as_u64() else {
                    return false;
                };
                let Some(output) = self.workspaces.get(&id).map(|(o, _)| o.clone()) else {
                    return false;
                };
                for (wid, (o, active)) in &mut self.workspaces {
                    if *o == output {
                        *active = *wid == id;
                    }
                }
            }
            "WindowsChanged" => {
                self.windows = body["windows"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|w| Some((w["id"].as_u64()?, window(w))))
                    .collect();
            }
            "WindowOpenedOrChanged" => {
                let w = &body["window"];
                let Some(id) = w["id"].as_u64() else {
                    return false;
                };
                self.windows.insert(id, window(w));
            }
            "WindowClosed" => {
                let Some(id) = body["id"].as_u64() else {
                    return false;
                };
                return self.windows.remove(&id).is_some();
            }
            "WindowLayoutsChanged" => {
                let mut changed = false;
                for change in body["changes"].as_array().into_iter().flatten() {
                    let (Some(id), layout) = (change[0].as_u64(), &change[1]) else {
                        continue;
                    };
                    if let Some(w) = self.windows.get_mut(&id) {
                        if w.floating.is_some() {
                            w.floating = floating_rect(layout);
                            changed = true;
                        }
                    }
                }
                return changed;
            }
            _ => return false,
        }
        true
    }
}

fn window(w: &Value) -> Window {
    Window {
        workspace: w["workspace_id"].as_u64(),
        floating: if w["is_floating"].as_bool() == Some(true) {
            floating_rect(&w["layout"]).or(Some((0.0, 0.0, 0.0, 0.0)))
        } else {
            None
        },
    }
}

fn floating_rect(layout: &Value) -> Option<(f64, f64, f64, f64)> {
    let pos = layout["tile_pos_in_workspace_view"].as_array()?;
    let size = layout["tile_size"].as_array()?;
    Some((
        pos.first()?.as_f64()?,
        pos.get(1)?.as_f64()?,
        size.first()?.as_f64()?,
        size.get(1)?.as_f64()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(s: &mut State, json: &str) -> bool {
        s.apply(&serde_json::from_str(json).unwrap())
    }

    #[test]
    fn tiled_windows_cover_floating_ones_only_where_they_are() {
        let mut s = State::default();
        apply(
            &mut s,
            r#"{"WorkspacesChanged":{"workspaces":[
                {"id":1,"output":"A","is_active":true},{"id":2,"output":"A","is_active":false}]}}"#,
        );
        let niri = Niri {
            state: Arc::new(Mutex::new(State::default())),
        };
        let dock = (700.0, 1000.0, 500.0, 80.0);
        *niri.state.lock().unwrap() = s;
        assert!(!niri.covered(Some("A"), dock));
        let mut st = niri.state.lock().unwrap();
        // A floating window away from the dock, then moved over it.
        apply(
            &mut st,
            r#"{"WindowOpenedOrChanged":{"window":{"id":7,"workspace_id":1,"is_floating":true,
                "layout":{"tile_pos_in_workspace_view":[0.0,0.0],"tile_size":[300.0,300.0]}}}}"#,
        );
        drop(st);
        assert!(!niri.covered(Some("A"), dock));
        let mut st = niri.state.lock().unwrap();
        assert!(apply(
            &mut st,
            r#"{"WindowLayoutsChanged":{"changes":[[7,{"tile_pos_in_workspace_view":[800.0,900.0],"tile_size":[300.0,300.0]}]]}}"#,
        ));
        // A tiled window on the other workspace does not count until it is shown.
        apply(
            &mut st,
            r#"{"WindowOpenedOrChanged":{"window":{"id":8,"workspace_id":2,"is_floating":false,"layout":{}}}}"#,
        );
        apply(&mut st, r#"{"WindowClosed":{"id":7}}"#);
        drop(st);
        assert!(!niri.covered(Some("A"), dock));
        apply(
            &mut niri.state.lock().unwrap(),
            r#"{"WorkspaceActivated":{"id":2,"focused":true}}"#,
        );
        assert!(niri.covered(Some("A"), dock));
        assert!(!niri.covered(Some("B"), dock));
    }
}
