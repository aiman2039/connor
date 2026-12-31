//! Read-only session inspector (`/trace`): the calls of one thread at the left, the picked
//! call's sections at the right. Only the shown thread is loaded.
use connor_backend::{agent::ThreadStore, scope::UserState};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind};
use serde_json::Value;
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use super::view::steps::Steps;
use super::view::trace_view::KeptRows;

/// A longer input starts folded.
const OPEN_LINES: usize = 10;
const OPEN_BYTES: usize = 1000;
/// Rows one turn of the mouse wheel moves.
const WHEEL_ROWS: usize = 3;
/// How the texts start that Connor adds to a message; they are not the user's words.
const NOTES: [&str; 12] = [
    "[context]",
    "[hook]",
    "[check]",
    "[gate]",
    "[command]",
    "[background]",
    "[plan]",
    "[plan mode]",
    "[delegate]",
    "[handoff]",
    "[wake on child done]",
    "[Connor]",
];

/// One part of a call. `open` is how it starts; [`Inspector::is_open`] knows the user's folds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub title: String,
    pub text: String,
    pub open: bool,
}

impl Section {
    fn new(title: impl Into<String>, text: String, open: bool) -> Self {
        Self {
            title: title.into(),
            text,
            open,
        }
    }
}

/// The names of the tools by call id: a result has only the id.
type ToolNames = HashMap<String, String>;

/// Names a call also after the thread grew or was compacted; its place in the list can move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CallKey {
    /// A line of the trace file, counted with the old lines that a full trace dropped.
    Record(usize),
    /// A message, counted from the start of the thread.
    Message(usize),
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub key: CallKey,
    /// `14:02:11`, UTC; empty for a message without a record.
    pub time: String,
    pub label: String,
    pub model: String,
    pub sections: Vec<Section>,
    pub changed: bool,
    pub error: bool,
}

impl Call {
    /// The blocks of a message or of a list of messages, in order.
    fn blocks(v: &Value) -> Vec<&Value> {
        match v {
            Value::Array(items) => items.iter().flat_map(Self::blocks).collect(),
            Value::Null => Vec::new(),
            _ => vec![v],
        }
    }

    fn learn(names: &mut ToolNames, v: &Value) {
        for block in Self::blocks(v) {
            if let (Some("tool_use"), Some(id), Some(name)) = (
                block["type"].as_str(),
                block["id"].as_str(),
                block["name"].as_str(),
            ) {
                names.insert(id.into(), name.into());
            }
        }
    }

    fn result_of<'a>(block: &Value, names: &'a ToolNames) -> Option<&'a str> {
        (block["type"] == "tool_result").then(|| {
            block["tool_use_id"]
                .as_str()
                .and_then(|id| names.get(id))
                .map_or("a tool", String::as_str)
        })
    }

    fn block_text(block: &Value, names: &ToolNames) -> String {
        if let Some(name) = Self::result_of(block, names) {
            let failed = if block["is_error"] == true {
                " (failed)"
            } else {
                ""
            };
            let content = block["content"].as_str().unwrap_or_default();
            return format!("↳ {name}{failed}\n{content}");
        }
        match block["type"].as_str() {
            Some("tool_use") => {
                let mut text = format!("⚙ {}", block["name"].as_str().unwrap_or("tool"));
                match &block["input"] {
                    Value::Object(input) => {
                        for (key, value) in input {
                            let value = value
                                .as_str()
                                .map_or_else(|| value.to_string(), str::to_owned);
                            text.push_str(&format!("\n{key}: {value}"));
                        }
                    }
                    Value::Null => {}
                    input => text.push_str(&format!("\n{input}")),
                }
                text
            }
            Some("image") => {
                let name = block["name"].as_str().or_else(|| block["path"].as_str());
                format!("[image: {}]", name.unwrap_or("unnamed"))
            }
            _ => block
                .as_str()
                .or_else(|| block["text"].as_str())
                .or_else(|| block["content"].as_str())
                .map_or_else(|| block.to_string(), str::to_owned),
        }
    }

    fn text(v: &Value, names: &ToolNames) -> String {
        let texts: Vec<_> = Self::blocks(v)
            .into_iter()
            .map(|b| Self::block_text(b, names))
            .collect();
        texts.join("\n")
    }

    fn first_line(text: &str) -> &str {
        text.lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or_default()
    }

    /// The first line the user or the model wrote; Connor's own [`NOTES`] do not count.
    fn said(v: &Value) -> Option<String> {
        Self::blocks(v)
            .into_iter()
            .filter_map(|b| b["text"].as_str())
            .map(Self::first_line)
            .find(|l| !l.is_empty() && !NOTES.iter().any(|note| l.starts_with(note)))
            .map(str::to_owned)
    }

    /// `⚙ read_file auth.rs +2`: the first tool the model called, and how many more.
    fn did(output: &Value) -> Option<String> {
        let tools: Vec<_> = Self::blocks(output)
            .into_iter()
            .filter(|b| b["type"] == "tool_use")
            .collect();
        let first = tools.first()?;
        let mut label = format!("⚙ {}", first["name"].as_str().unwrap_or("tool"));
        if let Some(about) = Steps::about(&first["input"]) {
            let about = if about.contains(char::is_whitespace) {
                Self::first_line(&about)
            } else {
                about.rsplit('/').next().unwrap_or(&about)
            };
            label.push_str(&format!(" {about}"));
        }
        if tools.len() > 1 {
            label.push_str(&format!(" +{}", tools.len() - 1));
        }
        Some(label)
    }

    /// `Input · result of read_file`.
    fn input_title(input: &Value, names: &ToolNames) -> String {
        let results: Vec<_> = Self::blocks(input)
            .into_iter()
            .filter_map(|b| Self::result_of(b, names))
            .collect();
        match results.as_slice() {
            [] => "Input".into(),
            [one] => format!("Input · result of {one}"),
            many => format!("Input · {} tool results", many.len()),
        }
    }

    /// The system prompt in the parts the record names; what is left is one more part.
    fn system_sections(v: &Value, system: &str) -> Vec<Section> {
        let mut sections = Vec::new();
        let mut rest = system;
        for part in v["sections"].as_array().into_iter().flatten() {
            let Some((text, tail)) = part[1]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .and_then(|len| rest.split_at_checked(len))
            else {
                break;
            };
            let title = format!("System · {}", part[0].as_str().unwrap_or("Context"));
            sections.push(Section::new(title, text.into(), false));
            rest = tail.strip_prefix("\n\n").unwrap_or(tail);
        }
        if !rest.is_empty() {
            sections.push(Section::new("System prompt", rest.into(), false));
        }
        sections
    }

    /// What came back: the reply, or the events of a CLI turn.
    fn reply_sections(v: &Value, names: &ToolNames) -> Vec<Section> {
        let Some(events) = v["events"].as_array() else {
            let title = if v["cli"] == true {
                "CLI events · roles unavailable"
            } else {
                "Response"
            };
            return vec![Section::new(title, Self::text(&v["output"], names), true)];
        };
        events
            .iter()
            .map(|event| {
                let title = match event["role"].as_str() {
                    Some("user") => "User input",
                    Some("assistant") => "Response",
                    _ => "CLI event",
                };
                Section::new(title, Self::text(&event["content"], names), true)
            })
            .collect()
    }

    fn clock(at: Option<u64>) -> String {
        at.map_or_else(String::new, |t| {
            format!("{:02}:{:02}:{:02}", t / 3600 % 24, t / 60 % 60, t % 60)
        })
    }

    fn from_record(key: CallKey, v: &Value, previous: Option<&str>, names: &ToolNames) -> Self {
        let input = Self::text(&v["input"], names);
        let error = v["error"].as_str();
        let cli = v["cli"] == true;
        let system = v["system"].as_str().unwrap_or("Private to the CLI agent");
        let prompt = v["prompt"].as_str().unwrap_or_default();
        let changed = if cli {
            prompt.contains("[context]")
        } else {
            previous != Some(system) || input.contains("[context]")
        };
        let label = Self::said(&v["input"])
            .or_else(|| Self::did(&v["output"]))
            .or_else(|| Self::said(&v["output"]))
            .or_else(|| error.map(|e| Self::first_line(e).to_owned()))
            .unwrap_or_else(|| Self::first_line(&input).to_owned());

        let mut sections = Vec::new();
        if let Some(reason) = error {
            sections.push(Section::new("Error", reason.into(), true));
        }
        let reply = Self::reply_sections(v, names);
        sections.extend(reply.into_iter().filter(|s| !s.text.is_empty()));
        let short = input.len() <= OPEN_BYTES && input.lines().count() <= OPEN_LINES;
        let title = Self::input_title(&v["input"], names);
        sections.push(Section::new(title, input, short));
        if cli {
            sections.push(Section::new("Connor → CLI", prompt.into(), false));
        }
        sections.extend(Self::system_sections(v, system));
        Self {
            key,
            time: Self::clock(v["at"].as_u64()),
            label,
            model: v["model"].as_str().unwrap_or("Model unknown").to_owned(),
            sections,
            changed,
            error: error.is_some(),
        }
    }

    /// A saved message that no record covers.
    fn from_message(key: CallKey, role: &str, content: &Value, names: &ToolNames) -> Self {
        let body = Self::text(content, names);
        let label = Self::said(content)
            .or_else(|| Self::did(content))
            .unwrap_or_else(|| Self::first_line(&body).to_owned());
        Self {
            key,
            time: String::new(),
            label: format!("{role} · {label}"),
            model: "No prompt was saved for this message".into(),
            sections: vec![Section::new(role, body, true)],
            changed: false,
            error: false,
        }
    }

    fn load_failed(reason: String) -> Self {
        Self {
            key: CallKey::Failed,
            time: String::new(),
            label: "Load failed".into(),
            model: String::new(),
            sections: vec![Section::new("Error", reason, true)],
            changed: false,
            error: true,
        }
    }
}

/// The pane that has the keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pane {
    #[default]
    Calls,
    Details,
}

/// A place in the details: a section's title, or a line of its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub section: usize,
    pub line: Option<usize>,
}

/// A place that has the searched text. `at` is an index into [`Inspector::visible`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Match {
    at: usize,
    /// `None`: only the call's label, time or model has the text.
    place: Option<Place>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Inspector {
    root: PathBuf,
    threads: Vec<(String, String)>,
    thread: usize,
    pub calls: Arc<Vec<Call>>,
    /// The calls that pass the filter and the search, as indexes into `calls`.
    pub visible: Vec<usize>,
    /// Index into `visible`.
    pub selected: usize,
    /// The call the user picked or reads (index into `calls`): a search or a filter that
    /// hides it for a moment does not lose it. `usize::MAX` = none yet, so the newest.
    anchor: usize,
    pub pane: Pane,
    /// The picked section. Drawing moves it along when the user scrolls it off the screen.
    section: Cell<usize>,
    /// Sections the user folded or opened against their start.
    flipped: HashSet<(CallKey, usize)>,
    scroll: Cell<usize>,
    /// The user scrolled since the last draw.
    scrolled: Cell<bool>,
    /// The wrapped rows of the last draw.
    pub rows: KeptRows,
    /// What the next draw must bring on the screen.
    reveal: Cell<Option<Place>>,
    /// Rows of a pane at the last draw.
    room: Cell<usize>,
    /// At the last draw only the calls had room.
    calls_only: Cell<bool>,
    pub query: String,
    pub searching: bool,
    matches: Vec<Match>,
    hit: Option<usize>,
    filter: usize,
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
            anchor: usize::MAX,
            ..Self::default()
        };
        view.calls = Arc::new(view.read()?);
        view.refresh();
        Ok(view)
    }

    // ----- what the view draws -----

    pub fn goal(&self) -> &str {
        self.threads.get(self.thread).map_or("", |t| t.1.as_str())
    }

    /// `thread 3/12 · All calls`.
    pub fn status(&self) -> String {
        let filter = match self.filter {
            1 => "Context changed",
            2 => "Errors",
            _ => "All calls",
        };
        format!(
            "thread {}/{} · {filter}",
            self.thread + 1,
            self.threads.len()
        )
    }

    /// `match 2/5`, or how many were found; `None` without a search.
    pub fn found(&self) -> Option<String> {
        let count = self.matches.len();
        (!self.query.is_empty()).then(|| match self.hit {
            Some(hit) => format!("match {}/{count}", hit + 1),
            None => format!("{count} found"),
        })
    }

    pub fn call(&self) -> Option<&Call> {
        self.visible
            .get(self.selected)
            .and_then(|i| self.calls.get(*i))
    }

    pub fn section(&self) -> usize {
        self.section.get()
    }

    pub fn is_open(&self, section: usize) -> bool {
        self.call().is_some_and(|call| {
            let start = call.sections.get(section).is_some_and(|s| s.open);
            start != self.flipped.contains(&(call.key, section))
        })
    }

    /// The match the user is on, in the shown call.
    pub fn current_match(&self) -> Option<Place> {
        self.hit
            .and_then(|h| self.matches.get(h))
            .filter(|m| m.at == self.selected)
            .and_then(|m| m.place)
    }

    /// Whether this place of the shown call has the searched text.
    pub fn has_match(&self, place: Place) -> bool {
        self.matches
            .iter()
            .any(|m| m.at == self.selected && m.place == Some(place))
    }

    /// The search text in small letters; `None` without a search.
    pub fn needle(&self) -> Option<String> {
        (!self.query.is_empty()).then(|| self.query.to_lowercase())
    }

    /// What the next draw must show.
    pub fn wanted(&self) -> Option<Place> {
        self.reveal.get()
    }

    /// Notes what fits, so that a page is a page.
    pub fn sized(&self, room: usize, calls_only: bool) {
        self.room.set(room);
        self.calls_only.set(calls_only);
    }

    /// The first row of the details to draw. `places` has the place of each row, `target`
    /// is the row of [`Self::wanted`].
    pub fn first_row(&self, places: &[Place], target: Option<usize>) -> usize {
        let room = self.room.get();
        let limit = places.len().saturating_sub(room);
        let mut top = self.scroll.get().min(limit);
        if let Some(row) = target {
            // Low on the screen is not enough: what a section opens is below its title.
            if row < top || row >= top + room * 2 / 3 {
                top = row.saturating_sub(room / 4).min(limit);
            }
            self.reveal.set(None);
        }
        self.scroll.set(top);
        // After a scroll the pick is a title on the screen, so Enter folds what the user sees.
        let scrolled = self.scrolled.take();
        let picked = self.section.get();
        let mut shown = places.iter().skip(top).take(room);
        let stays = shown
            .clone()
            .any(|p| p.section == picked && (p.line.is_none() || !scrolled));
        if !stays
            && let Some(next) = shown
                .clone()
                .find(|p| p.line.is_none())
                .or_else(|| shown.next())
        {
            self.section.set(next.section);
        }
        top
    }

    /// The keys that work now, the ones needed most first: a narrow line drops the last.
    pub fn hints(&self) -> Vec<&'static str> {
        if self.searching {
            return vec!["Type to search", "Enter go to match", "Esc clear"];
        }
        let esc = if self.query.is_empty() {
            "Esc close"
        } else {
            "Esc clear search"
        };
        if self.call().is_none() {
            return vec![esc, "f filter", "/ find", "[ ] thread", "r reload"];
        }
        let mut hints = match self.pane {
            Pane::Calls => vec!["↑↓ call", "→ details", esc],
            Pane::Details => vec!["↑↓ section", "Enter fold", "← calls"],
        };
        if !self.matches.is_empty() {
            hints.push("n/N match");
        }
        hints.extend([
            "/ find",
            "PgUp PgDn page",
            "[ ] thread",
            "f filter",
            "r reload",
        ]);
        hints
    }

    // ----- loading -----

    fn read(&self) -> Result<Vec<Call>, String> {
        let (id, _) = self.threads.get(self.thread).ok_or("No thread")?;
        let (_, thread, _) = ThreadStore::new(&self.root)
            .load(id)
            .map_err(|e| e.to_string())?;
        let path = UserState::dir(&self.root)
            .join("threads")
            .join(format!("{id}.trace.ndjson"));

        let mut previous = None;
        let mut prompts = HashMap::new();
        let mut dropped = 0usize;
        let mut cursor = 0usize;
        let mut history = Vec::new();
        let mut names = ToolNames::new();
        let append_gap =
            |history: &mut Vec<Call>, names: &mut ToolNames, cursor: usize, end: usize| {
                let end = end.min(thread.messages.len());
                let gap = thread.messages.get(cursor..end).unwrap_or_default();
                for (n, m) in gap.iter().enumerate() {
                    let key = CallKey::Message(thread.compacted_messages + cursor + n);
                    let content = serde_json::json!(m.content);
                    Call::learn(names, &content);
                    let role = format!("{:?}", m.role);
                    history.push(Call::from_message(key, &role, &content, names));
                }
                cursor.max(end)
            };
        if path.is_file() && !path.is_symlink() {
            use std::io::BufRead as _;
            let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
            for (n, line) in std::io::BufReader::new(file).split(b'\n').enumerate() {
                let Ok(mut v) = serde_json::from_slice::<Value>(&line.map_err(|e| e.to_string())?)
                else {
                    continue;
                };
                if let Some(count) = v["dropped"].as_u64() {
                    dropped = usize::try_from(count).unwrap_or_default();
                }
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
                    cursor = append_gap(&mut history, &mut names, cursor, relative(start));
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
                let key = CallKey::Record(dropped + n);
                history.push(Call::from_record(key, &v, previous.as_deref(), &names));
                Call::learn(&mut names, &v["output"]);
                previous = v["system"].as_str().map(str::to_owned);
            }
        }
        append_gap(&mut history, &mut names, cursor, thread.messages.len());
        Ok(history)
    }

    /// Reads the thread again; the picked call, the folds and the scroll stay.
    fn reload(&mut self) {
        let calls = self
            .read()
            .unwrap_or_else(|reason| vec![Call::load_failed(reason)]);
        let shown = self.call().map(|c| c.key);
        // The calls can move in the list. When a compaction took the picked one, the next stays.
        let places: HashMap<_, _> = calls.iter().enumerate().map(|(i, c)| (c.key, i)).collect();
        let from = self.calls.get(self.anchor..).unwrap_or_default();
        self.anchor = from
            .iter()
            .find_map(|c| places.get(&c.key).copied())
            .unwrap_or(usize::MAX);
        self.calls = Arc::new(calls);
        self.rows = KeptRows::default();
        self.apply(shown);
    }

    fn open_thread(&mut self, thread: usize) {
        if thread == self.thread || thread >= self.threads.len() {
            return;
        }
        self.thread = thread;
        self.anchor = usize::MAX;
        self.pane = Pane::Calls;
        self.flipped.clear();
        self.show_top();
        self.reload();
    }

    /// Applies the filter and the search. The picked call stays, or the one before it.
    fn refresh(&mut self) {
        self.apply(self.call().map(|c| c.key));
    }

    /// [`Self::refresh`], where `shown` is the call that was on the screen.
    fn apply(&mut self, shown: Option<CallKey>) {
        let needle = self.needle();
        let mut visible = Vec::new();
        let mut matches = Vec::new();
        for (i, call) in self.calls.iter().enumerate() {
            let passes = match self.filter {
                1 => call.changed,
                2 => call.error,
                _ => true,
            };
            if !passes {
                continue;
            }
            if let Some(needle) = &needle {
                let before = matches.len();
                Self::find(call, needle, visible.len(), &mut matches);
                if matches.len() == before {
                    continue;
                }
            }
            visible.push(i);
        }
        self.selected = visible
            .partition_point(|i| *i <= self.anchor)
            .saturating_sub(1);
        self.visible = visible;
        self.matches = matches;
        self.hit = None;
        if self.call().map(|c| c.key) != shown {
            self.show_top();
        }
        if self.visible.is_empty() {
            self.pane = Pane::Calls;
        }
    }

    fn find(call: &Call, needle: &str, at: usize, matches: &mut Vec<Match>) {
        let before = matches.len();
        for (section, part) in call.sections.iter().enumerate() {
            let mut add = |line| {
                matches.push(Match {
                    at,
                    place: Some(Place { section, line }),
                });
            };
            if part.title.to_lowercase().contains(needle) {
                add(None);
            }
            for (n, line) in part.text.lines().enumerate() {
                if line.to_lowercase().contains(needle) {
                    add(Some(n));
                }
            }
        }
        let about = [&call.label, &call.time, &call.model];
        if matches.len() == before && about.iter().any(|t| t.to_lowercase().contains(needle)) {
            matches.push(Match { at, place: None });
        }
    }

    // ----- moving -----

    fn show_top(&self) {
        self.scroll.set(0);
        self.section.set(0);
        self.reveal.set(None);
    }

    fn pick_call(&mut self, at: usize) {
        let at = at.min(self.visible.len().saturating_sub(1));
        if at != self.selected {
            self.selected = at;
            self.hit = None;
            self.show_top();
        }
        self.pin();
    }

    /// The shown call is the one to keep.
    fn pin(&mut self) {
        if let Some(call) = self.visible.get(self.selected) {
            self.anchor = *call;
        }
    }

    fn pick_section(&self, section: usize) {
        let last = self
            .call()
            .map_or(0, |c| c.sections.len().saturating_sub(1));
        let section = section.min(last);
        self.section.set(section);
        self.reveal.set(Some(Place {
            section,
            line: None,
        }));
    }

    fn fold(&mut self) {
        let section = self.section.get();
        self.flip(section);
        self.pick_section(section);
    }

    fn flip(&mut self, section: usize) {
        if let Some(call) = self.call() {
            let key = (call.key, section);
            if !self.flipped.remove(&key) {
                self.flipped.insert(key);
            }
        }
    }

    /// Goes to the next or previous match and opens its section; a match in the label, time
    /// or model is in the calls. After a move by hand the search goes on from the picked call.
    fn jump(&mut self, forward: bool) {
        let count = self.matches.len();
        let at = match (self.hit, forward) {
            _ if count == 0 => return,
            (Some(hit), true) => (hit + 1) % count,
            (Some(hit), false) => (hit + count - 1) % count,
            (None, true) => self
                .matches
                .iter()
                .position(|m| m.at >= self.selected)
                .unwrap_or(0),
            (None, false) => self
                .matches
                .iter()
                .rposition(|m| m.at <= self.selected)
                .unwrap_or(count - 1),
        };
        let Some(Match { at: call, place }) = self.matches.get(at).copied() else {
            return;
        };
        self.pick_call(call);
        self.hit = Some(at);
        let Some(place) = place else {
            self.pane = Pane::Calls;
            return;
        };
        self.pane = Pane::Details;
        self.section.set(place.section);
        if !self.is_open(place.section) {
            self.flip(place.section);
        }
        self.reveal.set(Some(place));
    }

    /// Moves the details by `rows`; the calls when only they are on the screen.
    fn scroll(&mut self, rows: usize, down: bool) {
        let step = |from: usize| {
            if down {
                from.saturating_add(rows)
            } else {
                from.saturating_sub(rows)
            }
        };
        if self.calls_only.get() && self.pane == Pane::Calls {
            self.pick_call(step(self.selected));
        } else {
            self.pin();
            self.reveal.set(None);
            self.scrolled.set(true);
            self.scroll.set(step(self.scroll.get()));
        }
    }

    // ----- keys -----

    /// `false`: the key is not for the inspector (Esc in the calls closes the window).
    pub fn handle(&mut self, event: &Event) -> bool {
        match event {
            Event::Key(k)
                if k.kind != KeyEventKind::Release
                    && !k
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                if self.searching {
                    self.search_key(k.code);
                    return true;
                }
                self.key(k.code)
            }
            Event::Mouse(m) => {
                match m.kind {
                    MouseEventKind::ScrollUp => self.scroll(WHEEL_ROWS, false),
                    MouseEventKind::ScrollDown => self.scroll(WHEEL_ROWS, true),
                    _ => return false,
                }
                true
            }
            Event::Paste(text) => {
                if self.searching {
                    self.query.extend(text.chars().filter(|c| !c.is_control()));
                    self.refresh();
                }
                true
            }
            _ => false,
        }
    }

    fn search_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Enter => {
                self.searching = false;
                self.jump(true);
                return;
            }
            KeyCode::Esc => {
                self.query.clear();
                self.searching = false;
            }
            KeyCode::Backspace => {
                self.query.pop();
            }
            KeyCode::Char(c) => self.query.push(c),
            _ => return,
        }
        self.refresh();
    }

    fn key(&mut self, code: KeyCode) -> bool {
        let page = self.room.get().saturating_sub(1).max(1);
        match code {
            KeyCode::Char('/') => self.searching = true,
            KeyCode::Char('n') => self.jump(true),
            KeyCode::Char('N') => self.jump(false),
            KeyCode::Char('f') => {
                self.filter = (self.filter + 1) % 3;
                self.refresh();
            }
            KeyCode::Char('r') => self.reload(),
            KeyCode::Char('[') => self.open_thread(self.thread.saturating_sub(1)),
            KeyCode::Char(']') => self.open_thread(self.thread + 1),
            KeyCode::PageUp => self.scroll(page, false),
            KeyCode::PageDown => self.scroll(page, true),
            _ => {
                return match self.pane {
                    Pane::Calls => self.calls_key(code),
                    Pane::Details => self.details_key(code),
                };
            }
        }
        true
    }

    fn calls_key(&mut self, code: KeyCode) -> bool {
        match code {
            KeyCode::Up => self.pick_call(self.selected.saturating_sub(1)),
            KeyCode::Down => self.pick_call(self.selected + 1),
            KeyCode::Home => self.pick_call(0),
            KeyCode::End => self.pick_call(usize::MAX),
            KeyCode::Enter | KeyCode::Right if self.call().is_some() => {
                self.pin();
                self.pane = Pane::Details;
            }
            KeyCode::Esc if self.query.is_empty() => return false,
            KeyCode::Esc => {
                self.query.clear();
                self.refresh();
            }
            _ => {}
        }
        true
    }

    fn details_key(&mut self, code: KeyCode) -> bool {
        match code {
            KeyCode::Up => self.pick_section(self.section.get().saturating_sub(1)),
            KeyCode::Down => self.pick_section(self.section.get() + 1),
            KeyCode::Home => self.show_top(),
            KeyCode::End => self.scroll(usize::MAX, true),
            KeyCode::Enter => self.fold(),
            KeyCode::Esc | KeyCode::Left => self.pane = Pane::Calls,
            _ => {}
        }
        true
    }
}
