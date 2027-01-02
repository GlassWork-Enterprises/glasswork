use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryData {
    pub facts: Vec<String>,
    pub projects: Vec<String>,
    pub reminders: Vec<String>,
}

pub struct MemoryManager {
    path: PathBuf,
    cached: Option<MemoryData>,
}

impl MemoryManager {
    pub fn new() -> Self {
        let path = dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("/"))
            .join(crate::identity::HOME_FOLDER)
            .join("MEMORY.md");
        Self { path, cached: None }
    }

    pub fn get(&mut self) -> Result<MemoryData, Box<dyn std::error::Error + Send + Sync>> {
        if let Some(ref cached) = self.cached {
            return Ok(cached.clone());
        }

        if self.path.exists() {
            let content = std::fs::read_to_string(&self.path)?;
            let data = Self::parse_memory(&content);
            self.cached = Some(data.clone());
            Ok(data)
        } else {
            let data = MemoryData::default();
            self.save(&data)?;
            Ok(data)
        }
    }

    fn save(&mut self, data: &MemoryData) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let content = Self::serialize_memory(data);
        std::fs::write(&self.path, &content)?;
        self.cached = Some(data.clone());
        Ok(())
    }

    fn parse_memory(content: &str) -> MemoryData {
        let mut data = MemoryData::default();
        let mut current_section = "";

        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("## Facts") {
                current_section = "facts";
            } else if trimmed.starts_with("## Projects") {
                current_section = "projects";
            } else if trimmed.starts_with("## Reminders") {
                current_section = "reminders";
            } else if let Some(item) = trimmed.strip_prefix("- ") {
                let item = item.to_string();
                match current_section {
                    "facts" => data.facts.push(item),
                    "projects" => data.projects.push(item),
                    "reminders" => data.reminders.push(item),
                    _ => {}
                }
            }
        }

        data
    }

    fn serialize_memory(data: &MemoryData) -> String {
        let mut out = String::from("# Memory\n\n");

        out.push_str("## Facts\n");
        for item in &data.facts {
            out.push_str(&format!("- {}\n", item));
        }
        out.push('\n');

        out.push_str("## Projects\n");
        for item in &data.projects {
            out.push_str(&format!("- {}\n", item));
        }
        out.push('\n');

        out.push_str("## Reminders\n");
        for item in &data.reminders {
            out.push_str(&format!("- {}\n", item));
        }

        out
    }

    pub fn prompt_string(&mut self) -> String {
        match self.get() {
            Ok(data) => {
                let mut parts = Vec::new();
                if !data.facts.is_empty() {
                    parts.push(format!("Facts: {}", data.facts.join("; ")));
                }
                if !data.projects.is_empty() {
                    parts.push(format!("Projects: {}", data.projects.join("; ")));
                }
                if !data.reminders.is_empty() {
                    parts.push(format!("Reminders: {}", data.reminders.join("; ")));
                }
                if parts.is_empty() {
                    String::new()
                } else {
                    format!("\n\n[User Memory]\n{}", parts.join("\n"))
                }
            }
            Err(_) => String::new(),
        }
    }
}

impl Default for MemoryManager {
    fn default() -> Self {
        Self::new()
    }
}
