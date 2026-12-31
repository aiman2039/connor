//! Read-only session inspector. Only load the selected thread.
use connor_backend::{agent::ThreadStore, scope::UserState};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub label: String,
    pub sections: Vec<(String, String)>,
    pub changed: bool,
    pub error: bool,
    /// The label and the sections in lower case, for the search; made when one starts.
    lower: std::sync::OnceLock<String>,
}
impl Call {
    /// `query` is in lower case.
    fn has(&self, query: &str) -> bool {
        let lower = self.lower.get_or_init(|| {
            let mut all = self.label.to_lowercase();
            for (title, text) in &self.sections {
                all.push('\n');
                all.push_str(&title.to_lowercase());
                all.push('\n');
                all.push_str(&text.to_lowercase());
            }
            all
        });
        lower.contains(query)
    }
    fn text(v: &Value) -> String {
        match v {
            Value::Array(items) => items.iter().map(Self::text).collect::<Vec<_>>().join("\n"),
            Value::Null => String::new(),
            _ => v["text"]
                .as_str()
                .or_else(|| v["content"].as_str())
                .map_or_else(|| v.to_string(), str::to_owned),
        }
    }
    fn from_record(v: &Value, previous: Option<&str>) -> Self {
        let input = Self::text(&v["input"]);
        let error = v["error"].as_str();
        let cli = v["cli"] == true;
        let system = v["system"].as_str().unwrap_or("Private to the CLI agent");
        let prompt = v["prompt"].as_str().unwrap_or_default();
        let changed = if cli {
            prompt.contains("[context]")
        } else {
            previous != Some(system) || input.contains("[context]")
        };
        let time = v["at"].as_u64().unwrap_or_default();
        let label = format!(
            "{:02}:{:02}:{:02} {} {}",
            time / 3600 % 24,
            time / 60 % 60,
            time % 60,
            if error.is_some() {
                "!"
            } else if changed {
                "+"
            } else {
                "·"
            },
            input.lines().next().unwrap_or_default()
        );
        let mut sections = vec![
            (
                "Model".into(),
                v["model"].as_str().unwrap_or("Unavailable").to_owned(),
            ),
            ("Model input".into(), input),
        ];
        let mut rest = system;
        if let Some(parts) = v["sections"].as_array() {
            for part in parts {
                let Some(len) = part[1].as_u64().and_then(|n| usize::try_from(n).ok()) else {
                    break;
                };
                let Some((text, tail)) = rest.split_at_checked(len) else {
                    break;
                };
                sections.push((
                    format!("System · {}", part[0].as_str().unwrap_or("Context")),
                    text.into(),
                ));
                rest = tail.strip_prefix("\n\n").unwrap_or(tail);
            }
        }
        if !rest.is_empty() {
            sections.push(("System prompt".into(), rest.into()));
        }
        if cli {
            sections.push(("Connor → CLI".into(), prompt.into()));
        }
        if let Some(events) = v["events"].as_array() {
            for event in events {
                let title = match event["role"].as_str() {
                    Some("user") => "User input / tool result",
                    Some("assistant") => "Assistant",
                    _ => "CLI event",
                };
                sections.push((title.into(), Self::text(&event["content"])));
            }
        } else {
            let title = if cli {
                "CLI events · roles unavailable"
            } else {
                "Response"
            };
            sections.push((title.into(), Self::text(&v["output"])));
        }
        if let Some(reason) = error {
            sections.push(("Error".into(), reason.into()));
        }
        Self {
            label,
            sections,
            changed,
            error: error.is_some(),
            lower: std::sync::OnceLock::new(),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inspector {
    root: PathBuf,
    threads: Vec<(String, String)>,
    thread: usize,
    pub calls: Arc<Vec<Call>>,
    pub visible: Vec<usize>,
    pub selected: usize,
    scroll: std::cell::Cell<usize>,
    pub query: String,
    pub searching: bool,
    pub filter: usize,
    pub expanded: bool,
}
impl Inspector {
    pub fn new(root: &Path, current: Option<&str>) -> Result<Self, String> {
        let threads: Vec<_> = ThreadStore::new(root)
            .list()
            .map_err(|e| e.to_string())?
            .into_iter()
            .rev()
            .map(|h| (h.id, h.goal))
            .collect();
        if threads.is_empty() {
            return Err("No saved threads".into());
        }
        let thread = threads
            .iter()
            .position(|t| Some(t.0.as_str()) == current)
            .unwrap_or_default();
        let mut view = Self {
            root: root.into(),
            threads,
            thread,
            calls: Arc::default(),
            visible: Vec::new(),
            selected: 0,
            scroll: std::cell::Cell::new(0),
            query: String::new(),
            searching: false,
            filter: 0,
            expanded: false,
        };
        view.load()?;
        Ok(view)
    }
    pub fn title(&self) -> String {
        format!(
            "Session {}/{} · {} · {} · /{}{}",
            self.thread + 1,
            self.threads.len(),
            self.threads.get(self.thread).map_or("", |t| t.1.as_str()),
            match self.filter {
                1 => "Context changed",
                2 => "Errors",
                _ => "All calls",
            },
            self.query,
            if self.searching { "▏" } else { "" }
        )
    }
    fn load(&mut self) -> Result<(), String> {
        let (id, _) = self.threads.get(self.thread).ok_or("No thread")?;
        let (_, thread, _) = ThreadStore::new(&self.root)
            .load(id)
            .map_err(|e| e.to_string())?;
        let path = UserState::dir(&self.root)
            .join("threads")
            .join(format!("{id}.trace.ndjson"));

        let mut previous = None;
        let mut prompts = std::collections::HashMap::new();
        let mut cursor = 0usize;
        let mut history = Vec::new();
        let append_gap = |history: &mut Vec<Call>, mut cursor: usize, end: usize| {
            let end = end.min(thread.messages.len());
            while cursor < end {
                if let Some(m) = thread.messages.get(cursor) {
                    let body = Call::text(&serde_json::json!(m.content));
                    history.push(Call {
                        label: format!(
                            "{:?} · {}",
                            m.role,
                            body.lines().next().unwrap_or_default()
                        ),
                        sections: vec![
                            (format!("{:?}", m.role), body),
                            (
                                "System prompt".into(),
                                "Unavailable for this historical message".into(),
                            ),
                        ],
                        changed: false,
                        error: false,
                        lower: std::sync::OnceLock::new(),
                    });
                }
                cursor += 1;
            }
            cursor
        };
        if path.is_file() && !path.is_symlink() {
            use std::io::BufRead as _;
            let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
            for line in std::io::BufReader::new(file).split(b'\n') {
                let Ok(mut v) = serde_json::from_slice::<Value>(&line.map_err(|e| e.to_string())?)
                else {
                    continue;
                };
                // A prompt is stored once; later calls only name it.
                if let Some(sha) = v["system_sha"].as_str().map(str::to_owned) {
                    if v["system"].is_string() {
                        prompts.insert(sha, v["system"].clone());
                    } else {
                        v["system"] = prompts
                            .get(&sha)
                            .cloned()
                            .unwrap_or_else(|| "Not in the trace any more".into());
                    }
                }
                if !v["input"].is_array() {
                    continue;
                }
                if let Some(start) = v["index"]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .and_then(|n| n.checked_sub(1))
                {
                    let relative = |i: usize| i.saturating_sub(thread.compacted_messages);
                    cursor = append_gap(&mut history, cursor, relative(start));
                    let count = |key: &str| v[key].as_array().map_or(0, Vec::len);
                    let len = if v["cli"] == true {
                        1 + count("output") + count("events")
                    } else {
                        count("input") + usize::from(v["output"].is_array())
                    };
                    let end = start.saturating_add(len);
                    if v.get("end").is_none()
                        || v["end"].as_u64().and_then(|n| usize::try_from(n).ok()) == Some(end)
                    {
                        cursor = cursor.max(relative(end));
                    }
                }
                history.push(Call::from_record(&v, previous.as_deref()));
                previous = v["system"].as_str().map(str::to_owned);
            }
        }
        append_gap(&mut history, cursor, thread.messages.len());
        self.calls = Arc::new(history);
        self.show_last();
        Ok(())
    }
    fn show_last(&mut self) {
        self.visible.clear();
        self.refresh();
    }
    pub fn offset(&self, limit: usize) -> usize {
        let offset = self.scroll.get().min(limit);
        self.scroll.set(offset);
        offset
    }
    /// Applies the search and the filter. The chosen call stays while it matches, else the
    /// last one is chosen.
    fn refresh(&mut self) {
        let q = self.query.to_lowercase();
        let chosen = self.visible.get(self.selected).copied();
        self.visible = self
            .calls
            .iter()
            .enumerate()
            .filter(|(_, c)| match self.filter {
                1 => c.changed,
                2 => c.error,
                _ => true,
            })
            .filter(|(_, c)| q.is_empty() || c.has(&q))
            .map(|(i, _)| i)
            .collect();
        self.selected = chosen
            .and_then(|call| self.visible.iter().position(|i| *i == call))
            .unwrap_or_else(|| self.visible.len().saturating_sub(1));
        self.scroll.set(0);
    }
    pub fn handle(&mut self, event: &Event) -> bool {
        use KeyCode::{
            Backspace, Char, Down, End, Enter, Esc, Home, Left, PageDown, PageUp, Right, Up,
        };
        let code = match event {
            Event::Key(k)
                if k.kind != KeyEventKind::Release
                    && !k
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                k.code
            }
            Event::Mouse(m) => match m.kind {
                MouseEventKind::ScrollUp => PageUp,
                MouseEventKind::ScrollDown => PageDown,
                _ => return false,
            },
            Event::Paste(text) => {
                if self.searching {
                    self.query.extend(text.chars().filter(|c| !c.is_control()));
                    self.refresh();
                }
                return true;
            }
            _ => return false,
        };
        if self.searching {
            match code {
                Esc => {
                    self.query.clear();
                    self.searching = false;
                }
                Enter => {
                    self.searching = false;
                    return true;
                }
                Backspace => {
                    self.query.pop();
                }
                Char(c) => self.query.push(c),
                _ => return true,
            }
            self.refresh();
            return true;
        }
        match code {
            Esc => return false,
            Char('/') => self.searching = true,
            Char('f') => {
                self.filter = (self.filter + 1) % 3;
                self.refresh();
            }
            Char('r') | Left | Right => {
                let old = self.thread;
                if code == Left {
                    self.thread = self.thread.saturating_sub(1);
                } else if code == Right {
                    self.thread = (self.thread + 1).min(self.threads.len().saturating_sub(1));
                }
                if let Err(reason) = self.load() {
                    self.thread = old;
                    self.calls = Arc::new(vec![Call {
                        label: "Load failed".into(),
                        sections: vec![("Error".into(), reason)],
                        changed: false,
                        error: true,
                        lower: std::sync::OnceLock::new(),
                    }]);
                    self.show_last();
                }
            }
            Up | Down | Home | End => {
                let last = self.visible.len().saturating_sub(1);
                self.selected = match code {
                    Home => 0,
                    End => last,
                    Up => self.selected.saturating_sub(1),
                    _ => (self.selected + 1).min(last),
                };
                self.scroll.set(0);
            }
            PageUp => self.scroll.set(self.scroll.get().saturating_sub(5)),
            PageDown => self.scroll.set(self.scroll.get().saturating_add(5)),
            Enter => {
                self.expanded = !self.expanded;
                self.scroll.set(0);
            }
            _ => {}
        }
        true
    }
}
