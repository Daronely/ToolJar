//! Tool registry and search.

use crate::tool::{Tab, Tool, ToolInfo};

pub struct ToolEntry {
    pub info: ToolInfo,
    pub tool: Box<dyn Tool>,
    /// Name of the plugin that provided the tool, if any.
    pub plugin: Option<String>,
}

#[derive(Default)]
pub struct Registry {
    entries: Vec<ToolEntry>,
}

impl Registry {
    pub fn new() -> Self {
        Self { entries: Vec::new() }
    }

    /// Register a built-in tool.
    pub fn register(&mut self, tool: Box<dyn Tool>) {
        let info = tool.info();
        self.entries.retain(|e| e.info.id != info.id);
        self.entries.push(ToolEntry { info, tool, plugin: None });
    }

    /// Register a tool provided by a plugin.
    pub fn register_plugin_tool(&mut self, info: ToolInfo, tool: Box<dyn Tool>, plugin: String) {
        self.entries.retain(|e| e.info.id != info.id);
        self.entries.push(ToolEntry { info, tool, plugin: Some(plugin) });
    }

    pub fn entries(&self) -> &[ToolEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.entries.iter().position(|e| e.info.id == id)
    }

    pub fn info(&self, id: &str) -> Option<ToolInfo> {
        self.entries.iter().find(|e| e.info.id == id).map(|e| e.info)
    }

    pub fn entry_mut(&mut self, index: usize) -> &mut ToolEntry {
        &mut self.entries[index]
    }

    /// Indices of the tools that belong to a tab, in registration order.
    pub fn by_tab(&self, tab: Tab) -> Vec<usize> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.info.tab == tab)
            .map(|(i, _)| i)
            .collect()
    }

    /// Case insensitive search over names, keywords and descriptions.
    /// Results are ordered by relevance.
    pub fn search(&self, query: &str) -> Vec<usize> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        let mut scored: Vec<(i32, usize)> = Vec::new();
        for (index, entry) in self.entries.iter().enumerate() {
            let info = &entry.info;
            let name = info.name.to_lowercase();
            let mut score = 0;
            if name == q {
                score += 1000;
            } else if name.starts_with(&q) {
                score += 500;
            } else if name.contains(&q) {
                score += 250;
            }
            if info.id.to_lowercase().contains(&q) {
                score += 120;
            }
            for kw in info.keywords {
                let kw = kw.to_lowercase();
                if kw == q {
                    score += 200;
                } else if kw.contains(&q) || q.contains(&kw) {
                    score += 90;
                }
            }
            if info.description.to_lowercase().contains(&q) {
                score += 60;
            }
            if info.tab.title().to_lowercase().contains(&q) {
                score += 40;
            }
            if score > 0 {
                scored.push((score, index));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, i)| i).collect()
    }
}
