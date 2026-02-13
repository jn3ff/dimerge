use axum::{
    Json, Router,
    extract::{Path, Query, State},
    response::{Html, IntoResponse},
    routing::get,
};
use clap::Parser;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, fs, net::SocketAddr, path::PathBuf, sync::Arc};

const UI_HTML: &str = include_str!("viewer_ui.html");

// --- Types matching the project's AnalyzedRecord / ExtractedRecord ---

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Classification {
    Good,
    Bad,
}

impl Classification {
    fn as_str(&self) -> &'static str {
        match self {
            Classification::Good => "good",
            Classification::Bad => "bad",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct AnalyzedRecord {
    id: String,
    content: String,
    timestamp: String,
    initial_class: Classification,
    pov_good: String,
    pov_bad: String,
    pov_synthesis: String,
    determined_meaningful: bool,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
struct ExtractedRecord {
    id: String,
    content: String,
    timestamp: String,
    initial_class: Classification,
    pov_good: String,
    pov_bad: String,
    pov_synthesis: String,
    pov_synthesis_cleaned: String,
    determined_meaningful: bool,
}

// --- Tree types (matching tree.json format) ---

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type")]
enum TreeNode {
    Leaf {
        id: String,
        analysis_id: String,
        synthesis: String,
    },
    Merge {
        id: String,
        left: String,
        right: String,
        synthesis: String,
    },
}

#[derive(Debug, Clone, Deserialize)]
struct MergeTree {
    nodes: HashMap<String, TreeNode>,
    root: Option<String>,
    #[allow(dead_code)]
    leaf_order: Vec<String>,
    current_level: Vec<String>,
}

// --- API response types ---

#[derive(Debug, Clone, Serialize)]
struct EntryMeta {
    id: String,
    timestamp: String,
    content_preview: String,
    initial_class: String,
    meaningful: bool,
    has_extracted: bool,
}

#[derive(Debug, Clone, Serialize)]
struct EntryFull {
    id: String,
    content: String,
    timestamp: String,
    initial_class: String,
    meaningful: bool,
    pov_good: String,
    pov_bad: String,
    pov_synthesis: String,
    pov_synthesis_cleaned: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SearchQuery {
    q: String,
}

#[derive(Debug, Clone, Serialize)]
struct SearchHit {
    id: String,
    field: String,
    snippet: String,
}

// --- Tree API response types ---

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type")]
enum TreeNodeResponse {
    Leaf {
        id: String,
        analysis_id: String,
        synthesis: String,
        tweet_preview: Option<String>,
        tweet_timestamp: Option<String>,
    },
    Merge {
        id: String,
        left: String,
        right: String,
        synthesis: String,
    },
}

#[derive(Debug, Clone, Serialize)]
struct TreeResponse {
    nodes: HashMap<String, TreeNodeResponse>,
    root: Option<String>,
    current_level: Vec<String>,
    leaf_count: usize,
    merge_count: usize,
}

// --- In-memory data store ---

struct AppData {
    entries_meta: Vec<EntryMeta>,
    analyzed: HashMap<String, AnalyzedRecord>,
    extracted: HashMap<String, ExtractedRecord>,
    tree: Option<MergeTree>,
}

// --- CLI ---

#[derive(Parser)]
#[command(name = "viewer", about = "Browse analyzed tweet data")]
struct Cli {
    #[arg(short, long, default_value = "output")]
    output: String,
    #[arg(short, long, default_value_t = 3000)]
    port: u16,
}

// --- Data loading ---

fn load_data(output_dir: &str) -> AppData {
    let base = PathBuf::from(output_dir);

    let analyzed = load_analyzed(&base.join("analyzed"));
    let extracted = load_extracted(&base.join("extracted"));
    let tree = load_tree(&base);

    let mut entries_meta: Vec<EntryMeta> = analyzed
        .values()
        .map(|a| EntryMeta {
            id: a.id.clone(),
            timestamp: a.timestamp.clone(),
            content_preview: truncate(&a.content, 100),
            initial_class: a.initial_class.as_str().to_string(),
            meaningful: a.determined_meaningful,
            has_extracted: extracted.contains_key(&a.id),
        })
        .collect();

    entries_meta.sort_by(|a, b| a.timestamp.cmp(&b.timestamp));

    eprintln!(
        "Loaded {} analyzed, {} extracted entries",
        analyzed.len(),
        extracted.len()
    );

    AppData {
        entries_meta,
        analyzed,
        extracted,
        tree,
    }
}

fn load_tree(base: &PathBuf) -> Option<MergeTree> {
    // Try tree.json first
    let tree_path = base.join("tree.json");
    if let Ok(data) = fs::read_to_string(&tree_path) {
        match serde_json::from_str::<MergeTree>(&data) {
            Ok(tree) => {
                eprintln!("Loaded tree from {}", tree_path.display());
                return Some(tree);
            }
            Err(e) => eprintln!("Warning: failed to parse {}: {e}", tree_path.display()),
        }
    }

    // Try tree-*.json files
    if let Ok(entries) = fs::read_dir(base) {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name.starts_with("tree") && name.ends_with(".json") && name != "tree.json" {
                    if let Ok(data) = fs::read_to_string(&path) {
                        match serde_json::from_str::<MergeTree>(&data) {
                            Ok(tree) => {
                                eprintln!("Loaded tree from {}", path.display());
                                return Some(tree);
                            }
                            Err(e) => {
                                eprintln!("Warning: failed to parse {}: {e}", path.display())
                            }
                        }
                    }
                }
            }
        }
    }

    eprintln!("No tree data found");
    None
}

fn load_analyzed(dir: &PathBuf) -> HashMap<String, AnalyzedRecord> {
    let mut map = HashMap::new();
    let Ok(entries) = fs::read_dir(dir) else {
        eprintln!("Warning: cannot read {}", dir.display());
        return map;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "json") && entry.file_type().is_ok_and(|ft| ft.is_file()) {
            if let Ok(data) = fs::read_to_string(&path) {
                match serde_json::from_str::<AnalyzedRecord>(&data) {
                    Ok(rec) => {
                        map.insert(rec.id.clone(), rec);
                    }
                    Err(e) => eprintln!("Warning: failed to parse {}: {e}", path.display()),
                }
            }
        }
    }
    map
}

fn load_extracted(dir: &PathBuf) -> HashMap<String, ExtractedRecord> {
    let mut map = HashMap::new();
    let Ok(entries) = fs::read_dir(dir) else {
        eprintln!("Warning: cannot read {}", dir.display());
        return map;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "json") && entry.file_type().is_ok_and(|ft| ft.is_file()) {
            if let Ok(data) = fs::read_to_string(&path) {
                match serde_json::from_str::<ExtractedRecord>(&data) {
                    Ok(rec) => {
                        map.insert(rec.id.clone(), rec);
                    }
                    Err(e) => eprintln!("Warning: failed to parse {}: {e}", path.display()),
                }
            }
        }
        // Also scan subdirectories (e.g. partial-*)
        if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
            load_extracted_subdir(&path, &mut map);
        }
    }
    map
}

fn load_extracted_subdir(dir: &PathBuf, map: &mut HashMap<String, ExtractedRecord>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "json") {
            if let Ok(data) = fs::read_to_string(&path) {
                match serde_json::from_str::<ExtractedRecord>(&data) {
                    Ok(rec) => {
                        map.insert(rec.id.clone(), rec);
                    }
                    Err(e) => eprintln!("Warning: failed to parse {}: {e}", path.display()),
                }
            }
        }
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        let mut end = max;
        while !s.is_char_boundary(end) && end > 0 {
            end -= 1;
        }
        format!("{}...", &s[..end])
    }
}

// --- Route handlers ---

async fn serve_ui() -> Html<&'static str> {
    Html(UI_HTML)
}

async fn get_entries(State(data): State<Arc<AppData>>) -> Json<Vec<EntryMeta>> {
    Json(data.entries_meta.clone())
}

async fn get_entry(
    State(data): State<Arc<AppData>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let Some(analyzed) = data.analyzed.get(&id) else {
        return (
            axum::http::StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": "not found"})),
        )
            .into_response();
    };

    let extracted = data.extracted.get(&id);

    let entry = EntryFull {
        id: analyzed.id.clone(),
        content: analyzed.content.clone(),
        timestamp: analyzed.timestamp.clone(),
        initial_class: analyzed.initial_class.as_str().to_string(),
        meaningful: analyzed.determined_meaningful,
        pov_good: extracted
            .map(|e| &e.pov_good)
            .unwrap_or(&analyzed.pov_good)
            .clone(),
        pov_bad: extracted
            .map(|e| &e.pov_bad)
            .unwrap_or(&analyzed.pov_bad)
            .clone(),
        pov_synthesis: extracted
            .map(|e| &e.pov_synthesis)
            .unwrap_or(&analyzed.pov_synthesis)
            .clone(),
        pov_synthesis_cleaned: extracted.map(|e| e.pov_synthesis_cleaned.clone()),
    };

    Json(entry).into_response()
}

async fn search(
    State(data): State<Arc<AppData>>,
    Query(params): Query<SearchQuery>,
) -> Json<Vec<SearchHit>> {
    let query = params.q.to_lowercase();
    if query.is_empty() {
        return Json(vec![]);
    }

    let mut hits = Vec::new();
    for meta in &data.entries_meta {
        let id = &meta.id;
        let analyzed = data.analyzed.get(id);
        let extracted = data.extracted.get(id);

        let field_values: Vec<(&str, Option<&str>)> = vec![
            ("content", analyzed.map(|a| a.content.as_str())),
            ("pov_good", analyzed.map(|a| a.pov_good.as_str())),
            ("pov_bad", analyzed.map(|a| a.pov_bad.as_str())),
            (
                "pov_synthesis",
                analyzed.map(|a| a.pov_synthesis.as_str()),
            ),
            (
                "pov_synthesis_cleaned",
                extracted.map(|e| e.pov_synthesis_cleaned.as_str()),
            ),
        ];

        for (field_name, value) in &field_values {
            if let Some(text) = value {
                let lower = text.to_lowercase();
                if let Some(pos) = lower.find(&query) {
                    let start = pos.saturating_sub(40);
                    let end = (pos + query.len() + 40).min(text.len());
                    // Align to char boundaries
                    let mut s = start;
                    while !text.is_char_boundary(s) && s > 0 {
                        s -= 1;
                    }
                    let mut e = end;
                    while !text.is_char_boundary(e) && e < text.len() {
                        e += 1;
                    }
                    let snippet = format!(
                        "{}{}{}",
                        if s > 0 { "..." } else { "" },
                        &text[s..e],
                        if e < text.len() { "..." } else { "" }
                    );
                    hits.push(SearchHit {
                        id: id.clone(),
                        field: field_name.to_string(),
                        snippet,
                    });
                    break; // one hit per entry is enough for listing
                }
            }
        }
    }

    Json(hits)
}

async fn get_tree(State(data): State<Arc<AppData>>) -> impl IntoResponse {
    let Some(tree) = &data.tree else {
        return (
            axum::http::StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": "no tree data available"})),
        )
            .into_response();
    };

    let nodes: HashMap<String, TreeNodeResponse> = tree
        .nodes
        .iter()
        .map(|(k, v)| {
            let resp = match v {
                TreeNode::Leaf {
                    id,
                    analysis_id,
                    synthesis,
                } => {
                    let analyzed = data.analyzed.get(analysis_id);
                    TreeNodeResponse::Leaf {
                        id: id.clone(),
                        analysis_id: analysis_id.clone(),
                        synthesis: synthesis.clone(),
                        tweet_preview: analyzed.map(|a| truncate(&a.content, 120)),
                        tweet_timestamp: analyzed.map(|a| a.timestamp.clone()),
                    }
                }
                TreeNode::Merge {
                    id,
                    left,
                    right,
                    synthesis,
                } => TreeNodeResponse::Merge {
                    id: id.clone(),
                    left: left.clone(),
                    right: right.clone(),
                    synthesis: synthesis.clone(),
                },
            };
            (k.clone(), resp)
        })
        .collect();

    let leaf_count = nodes
        .values()
        .filter(|n| matches!(n, TreeNodeResponse::Leaf { .. }))
        .count();
    let merge_count = nodes
        .values()
        .filter(|n| matches!(n, TreeNodeResponse::Merge { .. }))
        .count();

    Json(TreeResponse {
        nodes,
        root: tree.root.clone(),
        current_level: tree.current_level.clone(),
        leaf_count,
        merge_count,
    })
    .into_response()
}

// --- Main ---

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let data = Arc::new(load_data(&cli.output));

    let app = Router::new()
        .route("/", get(serve_ui))
        .route("/api/entries", get(get_entries))
        .route("/api/entry/{id}", get(get_entry))
        .route("/api/search", get(search))
        .route("/api/tree", get(get_tree))
        .with_state(data);

    let addr = SocketAddr::from(([127, 0, 0, 1], cli.port));
    eprintln!("Viewer running at http://{addr}");

    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    axum::serve(listener, app).await.unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- truncate ---

    #[test]
    fn truncate_short_string() {
        assert_eq!(truncate("hello", 10), "hello");
    }

    #[test]
    fn truncate_exact_length() {
        assert_eq!(truncate("hello", 5), "hello");
    }

    #[test]
    fn truncate_long_string() {
        assert_eq!(truncate("hello world", 5), "hello...");
    }

    #[test]
    fn truncate_empty_string() {
        assert_eq!(truncate("", 10), "");
    }

    #[test]
    fn truncate_unicode_boundary() {
        // "café" has a multi-byte 'é' — truncating at byte 3 would land mid-char
        let result = truncate("café", 3);
        // Should safely truncate at char boundary
        assert!(result.ends_with("..."));
        assert!(result.len() <= 6 + 3); // max 3 bytes + "..."
    }

    // --- Classification ---

    #[test]
    fn classification_as_str() {
        assert_eq!(Classification::Good.as_str(), "good");
        assert_eq!(Classification::Bad.as_str(), "bad");
    }

    #[test]
    fn classification_deserialize() {
        let good: Classification = serde_json::from_str("\"good\"").unwrap();
        assert!(matches!(good, Classification::Good));
        let bad: Classification = serde_json::from_str("\"bad\"").unwrap();
        assert!(matches!(bad, Classification::Bad));
    }

    // --- Data loading with fixtures ---

    fn setup_test_output(dir: &std::path::Path) {
        let analyzed_dir = dir.join("analyzed");
        std::fs::create_dir_all(&analyzed_dir).unwrap();

        let record = serde_json::json!({
            "id": "tweet-1",
            "content": "test tweet content for searching",
            "timestamp": "2024-01-15T10:00:00Z",
            "initial_class": "good",
            "pov_good": "very kind person",
            "pov_bad": "possibly performative",
            "pov_synthesis": "complex individual with dual nature",
            "determined_meaningful": true
        });
        std::fs::write(
            analyzed_dir.join("tweet-1.json"),
            serde_json::to_string_pretty(&record).unwrap(),
        )
        .unwrap();

        let record2 = serde_json::json!({
            "id": "tweet-2",
            "content": "another tweet entirely different",
            "timestamp": "2024-02-20T12:00:00Z",
            "initial_class": "bad",
            "pov_good": "perhaps misunderstood",
            "pov_bad": "hostile undertones",
            "pov_synthesis": "defensive coping mechanism",
            "determined_meaningful": false
        });
        std::fs::write(
            analyzed_dir.join("tweet-2.json"),
            serde_json::to_string_pretty(&record2).unwrap(),
        )
        .unwrap();
    }

    fn setup_test_extracted(dir: &std::path::Path) {
        let extracted_dir = dir.join("extracted");
        std::fs::create_dir_all(&extracted_dir).unwrap();

        let record = serde_json::json!({
            "id": "tweet-1",
            "content": "test tweet content for searching",
            "timestamp": "2024-01-15T10:00:00Z",
            "initial_class": "good",
            "pov_good": "very kind person",
            "pov_bad": "possibly performative",
            "pov_synthesis": "complex individual with dual nature",
            "pov_synthesis_cleaned": "cleaned psychological portrait",
            "determined_meaningful": true
        });
        std::fs::write(
            extracted_dir.join("tweet-1.json"),
            serde_json::to_string_pretty(&record).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn load_analyzed_from_dir() {
        let dir = tempfile::tempdir().unwrap();
        setup_test_output(dir.path());
        let map = load_analyzed(&dir.path().join("analyzed"));
        assert_eq!(map.len(), 2);
        assert!(map.contains_key("tweet-1"));
        assert!(map.contains_key("tweet-2"));
    }

    #[test]
    fn load_analyzed_empty_dir() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("analyzed")).unwrap();
        let map = load_analyzed(&dir.path().join("analyzed"));
        assert!(map.is_empty());
    }

    #[test]
    fn load_analyzed_missing_dir() {
        let dir = tempfile::tempdir().unwrap();
        let map = load_analyzed(&dir.path().join("nonexistent"));
        assert!(map.is_empty());
    }

    #[test]
    fn load_extracted_from_dir() {
        let dir = tempfile::tempdir().unwrap();
        setup_test_extracted(dir.path());
        let map = load_extracted(&dir.path().join("extracted"));
        assert_eq!(map.len(), 1);
        assert!(map.contains_key("tweet-1"));
        assert_eq!(
            map["tweet-1"].pov_synthesis_cleaned,
            "cleaned psychological portrait"
        );
    }

    #[test]
    fn load_extracted_scans_subdirs() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("extracted").join("partial-2024-06-01");
        std::fs::create_dir_all(&sub).unwrap();

        let record = serde_json::json!({
            "id": "sub-1",
            "content": "sub content",
            "timestamp": "2024-06-15T00:00:00Z",
            "initial_class": "good",
            "pov_good": "g",
            "pov_bad": "b",
            "pov_synthesis": "s",
            "pov_synthesis_cleaned": "c",
            "determined_meaningful": true
        });
        std::fs::write(
            sub.join("sub-1.json"),
            serde_json::to_string_pretty(&record).unwrap(),
        )
        .unwrap();

        let map = load_extracted(&dir.path().join("extracted"));
        assert_eq!(map.len(), 1);
        assert!(map.contains_key("sub-1"));
    }

    // --- load_data integration ---

    #[test]
    fn load_data_builds_entries_meta() {
        let dir = tempfile::tempdir().unwrap();
        setup_test_output(dir.path());
        setup_test_extracted(dir.path());

        let data = load_data(dir.path().to_str().unwrap());
        assert_eq!(data.entries_meta.len(), 2);
        // Sorted by timestamp
        assert_eq!(data.entries_meta[0].id, "tweet-1");
        assert_eq!(data.entries_meta[1].id, "tweet-2");
        // tweet-1 has extracted
        assert!(data.entries_meta[0].has_extracted);
        // tweet-2 does not
        assert!(!data.entries_meta[1].has_extracted);
        // Classification
        assert_eq!(data.entries_meta[0].initial_class, "good");
        assert_eq!(data.entries_meta[1].initial_class, "bad");
        // Meaningful
        assert!(data.entries_meta[0].meaningful);
        assert!(!data.entries_meta[1].meaningful);
    }

    #[test]
    fn load_data_no_tree() {
        let dir = tempfile::tempdir().unwrap();
        setup_test_output(dir.path());
        let data = load_data(dir.path().to_str().unwrap());
        assert!(data.tree.is_none());
    }

    #[test]
    fn load_tree_from_file() {
        let dir = tempfile::tempdir().unwrap();
        let tree = serde_json::json!({
            "nodes": {
                "leaf1": {
                    "type": "Leaf",
                    "id": "leaf1",
                    "analysis_id": "tweet-1",
                    "synthesis": "test synthesis"
                }
            },
            "root": null,
            "leaf_order": ["leaf1"],
            "current_level": ["leaf1"]
        });
        std::fs::write(
            dir.path().join("tree.json"),
            serde_json::to_string(&tree).unwrap(),
        )
        .unwrap();

        let loaded = load_tree(&dir.path().to_path_buf());
        assert!(loaded.is_some());
        let t = loaded.unwrap();
        assert_eq!(t.nodes.len(), 1);
        assert!(t.root.is_none());
    }

    #[test]
    fn load_tree_finds_partial_tree() {
        let dir = tempfile::tempdir().unwrap();
        let tree = serde_json::json!({
            "nodes": {},
            "root": null,
            "leaf_order": [],
            "current_level": []
        });
        std::fs::write(
            dir.path().join("tree-partial-2024-06-01.json"),
            serde_json::to_string(&tree).unwrap(),
        )
        .unwrap();

        let loaded = load_tree(&dir.path().to_path_buf());
        assert!(loaded.is_some());
    }

    #[test]
    fn load_tree_missing_returns_none() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = load_tree(&dir.path().to_path_buf());
        assert!(loaded.is_none());
    }

    // --- EntryMeta construction ---

    #[test]
    fn entry_meta_content_preview_truncated() {
        let dir = tempfile::tempdir().unwrap();
        let analyzed_dir = dir.path().join("analyzed");
        std::fs::create_dir_all(&analyzed_dir).unwrap();

        let long_content = "a".repeat(200);
        let record = serde_json::json!({
            "id": "long",
            "content": long_content,
            "timestamp": "2024-01-01T00:00:00Z",
            "initial_class": "good",
            "pov_good": "",
            "pov_bad": "",
            "pov_synthesis": "",
            "determined_meaningful": true
        });
        std::fs::write(
            analyzed_dir.join("long.json"),
            serde_json::to_string_pretty(&record).unwrap(),
        )
        .unwrap();

        let data = load_data(dir.path().to_str().unwrap());
        assert_eq!(data.entries_meta.len(), 1);
        // Preview should be truncated to ~100 chars + "..."
        assert!(data.entries_meta[0].content_preview.len() <= 103 + 3);
        assert!(data.entries_meta[0].content_preview.ends_with("..."));
    }

    // --- Viewer CLI ---

    #[test]
    fn viewer_cli_defaults() {
        let cli = Cli::try_parse_from(["viewer"]).unwrap();
        assert_eq!(cli.output, "output");
        assert_eq!(cli.port, 3000);
    }

    #[test]
    fn viewer_cli_custom_port() {
        let cli = Cli::try_parse_from(["viewer", "-p", "8080"]).unwrap();
        assert_eq!(cli.port, 8080);
    }

    #[test]
    fn viewer_cli_custom_output() {
        let cli = Cli::try_parse_from(["viewer", "-o", "/data/results"]).unwrap();
        assert_eq!(cli.output, "/data/results");
    }
}
