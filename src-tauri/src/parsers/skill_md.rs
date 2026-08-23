use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde_yaml::Value;

use crate::errors::VibeError;

/// 解析 SKILL.md 文件，返回全部字段
pub fn parse_skill_md_full(
    path: &Path,
) -> Result<
    (
        String,
        String,
        Option<String>,
        Option<String>,
        Option<HashMap<String, String>>,
        String,
    ),
    VibeError,
> {
    let content = fs::read_to_string(path).map_err(|e| VibeError::InvalidSkillMd {
        reason: format!("Failed to read {}: {}", path.display(), e),
    })?;

    parse_frontmatter_full(&content)
}

/// 从 SKILL.md 内容中解析 YAML frontmatter，返回全部字段
fn parse_frontmatter_full(
    content: &str,
) -> Result<
    (
        String,
        String,
        Option<String>,
        Option<String>,
        Option<HashMap<String, String>>,
        String,
    ),
    VibeError,
> {
    // F15：UTF-8 BOM（Windows 记事本常见）不是空白字符，trim 不会去掉，
    // 会导致 starts_with("---") 判定失败 → 整个文件解析报错
    let content = content.trim_start_matches('\u{feff}').trim();

    // frontmatter 必须以 --- 开头（按行判断，容忍行尾空白）
    if !content
        .lines()
        .next()
        .map(|l| l.trim() == "---")
        .unwrap_or(false)
    {
        return Err(VibeError::InvalidSkillMd {
            reason: "Missing frontmatter (must start with ---)".to_string(),
        });
    }

    let mut lines = content.lines();
    lines.next(); // 跳过首行 ---

    // F15：按行寻找闭合 ---，不再用子串 find——
    // 否则 description 值里含 "---" 会提前截断 frontmatter
    let mut yaml_lines: Vec<&str> = Vec::new();
    let mut closed = false;
    for line in lines.by_ref() {
        if line.trim() == "---" {
            closed = true;
            break;
        }
        yaml_lines.push(line);
    }
    if !closed {
        return Err(VibeError::InvalidSkillMd {
            reason: "Missing closing --- in frontmatter".to_string(),
        });
    }

    let yaml_str = yaml_lines.join("\n");
    let body: String = lines.collect::<Vec<&str>>().join("\n").trim().to_string();

    // 解析 YAML
    let value: Value = serde_yaml::from_str(&yaml_str).map_err(|e| VibeError::InvalidSkillMd {
        reason: format!("YAML parse error: {}", e),
    })?;

    let map = match value {
        Value::Mapping(m) => m,
        _ => {
            return Err(VibeError::InvalidSkillMd {
                reason: "Frontmatter must be a YAML mapping".to_string(),
            });
        }
    };

    // 提取字段
    let name = get_string_from_yaml(&map, "name").unwrap_or_default();
    let description = get_string_from_yaml(&map, "description").unwrap_or_default();
    let license = get_string_from_yaml(&map, "license");
    let compatibility = get_string_from_yaml(&map, "compatibility");

    // 提取 metadata (HashMap)
    let metadata = get_metadata_from_yaml(&map, "metadata");

    Ok((name, description, license, compatibility, metadata, body))
}

/// 从 YAML Mapping 中提取字符串值
fn get_string_from_yaml(map: &serde_yaml::Mapping, key: &str) -> Option<String> {
    map.get(&Value::String(key.to_string()))
        .and_then(|v| match v {
            Value::String(s) => Some(s.clone()),
            _ => None,
        })
}

/// 从 YAML Mapping 中提取 metadata HashMap
fn get_metadata_from_yaml(
    map: &serde_yaml::Mapping,
    key: &str,
) -> Option<HashMap<String, String>> {
    map.get(&Value::String(key.to_string()))
        .and_then(|v| match v {
            Value::Mapping(m) => {
                let mut result = HashMap::new();
                for (k, v) in m {
                    if let (Value::String(key), Value::String(val)) = (k, v) {
                        result.insert(key.clone(), val.clone());
                    }
                }
                if result.is_empty() {
                    None
                } else {
                    Some(result)
                }
            }
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_frontmatter() {
        let content = r#"---
name: my-skill
description: A test skill
---
# Content here"#;

        let (name, desc, _, _, _, body) = parse_frontmatter_full(content).unwrap();
        assert_eq!(name, "my-skill");
        assert_eq!(desc, "A test skill");
        assert!(body.contains("Content here"));
    }

    #[test]
    fn test_parse_frontmatter_missing_fields() {
        let content = r#"---
name: my-skill
---
# Content"#;

        let (name, desc, _, _, _, _) = parse_frontmatter_full(content).unwrap();
        assert_eq!(name, "my-skill");
        assert_eq!(desc, "");
    }

    #[test]
    fn test_parse_no_frontmatter() {
        let content = "# Just markdown";
        assert!(parse_frontmatter_full(content).is_err());
    }

    #[test]
    fn test_parse_bom_prefixed() {
        // F15：BOM 开头的文件应正常解析
        let content = "\u{feff}---\nname: bom-skill\ndescription: has BOM\n---\nBody";
        let (name, desc, _, _, _, _) = parse_frontmatter_full(content).unwrap();
        assert_eq!(name, "bom-skill");
        assert_eq!(desc, "has BOM");
    }

    #[test]
    fn test_parse_dashes_inside_yaml_value() {
        // F15：YAML 值内部的 "---" 不得截断 frontmatter
        let content = "---\nname: dash\ndescription: a---b\n---\nBody";
        let (name, desc, _, _, _, _) = parse_frontmatter_full(content).unwrap();
        assert_eq!(name, "dash");
        assert_eq!(desc, "a---b");
    }

    #[test]
    fn test_parse_with_metadata() {
        let content = r#"---
name: test
description: Test skill
license: MIT
metadata:
  author: test-org
  version: "2.0"
---
Body"#;

        let (name, _, license, _, metadata, _) = parse_frontmatter_full(content).unwrap();
        assert_eq!(name, "test");
        assert_eq!(license, Some("MIT".to_string()));
        let meta = metadata.unwrap();
        assert_eq!(meta.get("author").unwrap(), "test-org");
        assert_eq!(meta.get("version").unwrap(), "2.0");
    }
}
