use std::fs;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 计算目录内容的 SHA-256 hex 哈希（递归哈希所有文件，用于比较 skill 内容是否一致）
pub fn dir_hash(dir: &Path) -> String {
    if !dir.exists() {
        return String::new();
    }
    let mut hasher = Sha256::new();
    hash_dir_recursive(dir, &mut hasher);
    format!("{:x}", hasher.finalize())
}

fn hash_dir_recursive(dir: &Path, hasher: &mut Sha256) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    let mut sorted: Vec<_> = entries.filter_map(|e| e.ok()).collect();
    sorted.sort_by_key(|e| e.file_name());

    for entry in sorted {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if is_hash_ignored_name(&name_str) {
            continue;
        }

        if path.is_dir() {
            hasher.update(b"dir:");
            hasher.update(name_str.as_bytes());
            hasher.update(b"\n");
            hash_dir_recursive(&path, hasher);
        } else if let Ok(content) = fs::read(&path) {
            hasher.update(b"file:");
            hasher.update(name_str.as_bytes());
            hasher.update(b":");
            hasher.update(&content);
            hasher.update(b"\n");
        }
    }
}

// ── P1：哈希缓存 ───────────────────────────────────────────────────────
// 缓存键为 (mtime_ns, size_bytes, file_count) 三元组；三元组全相等则复用缓存中
// 已存的真 SHA-256，不再读取文件内容。对外返回的始终是真哈希——content_hash 被前端
// useSkillAgentStatus.ts 用于冲突判定，绝不能退化成指纹（见 10 性能优化方案 P1）。

const CACHE_FILE: &str = ".vibe-hash-cache.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HashCache {
    /// 目录路径 -> (mtime_ns, 总字节数, 文件数, sha256)
    pub entries: std::collections::HashMap<String, (u64, u64, u64, String)>,
}

/// 从 vibe 目录加载哈希缓存。进程内维护全局单例：并发 load→modify→save
/// 时后写不再覆盖先写；首次从磁盘读取合并，之后直接返回全局快照。
pub fn load_hash_cache(vibe_dir: &Path) -> HashCache {
    let mut global = global_cache().lock().unwrap_or_else(|e| e.into_inner());
    if global.entries.is_empty() {
        if let Ok(content) = fs::read_to_string(vibe_dir.join(CACHE_FILE)) {
            if let Ok(disk) = serde_json::from_str::<HashCache>(&content) {
                global.entries.extend(disk.entries);
            }
        }
    }
    global.clone()
}

/// 原子写回缓存：写入临时文件后 rename，避免并发/中断损坏缓存文件。
/// 写回前裁剪已不存在的目录条目防止缓存无限膨胀，并将本快照 merge 进
/// 全局单例，保证多个并发扫描互不覆盖。
pub fn save_hash_cache(vibe_dir: &Path, cache: &mut HashCache) {
    cache.entries.retain(|key, _| Path::new(key).exists());
    let merged = {
        let mut global = global_cache().lock().unwrap_or_else(|e| e.into_inner());
        global.entries.extend(cache.entries.clone());
        // F23：对全局单例同步 retain——否则已删除路径的条目会在全局里永久留存，
        // 每次落盘都被反复写回
        global.entries.retain(|key, _| Path::new(key).exists());
        global.entries.clone()
    };
    let path = vibe_dir.join(CACHE_FILE);
    if let Some(parent) = path.parent() {
        if !parent.exists() {
            let _ = fs::create_dir_all(parent);
        }
    }
    let Ok(content) = serde_json::to_string(&HashCache { entries: merged }) else {
        return;
    };
    let tmp = vibe_dir.join(format!("{}.tmp", CACHE_FILE));
    if fs::write(&tmp, &content).is_ok() {
        let _ = fs::rename(&tmp, &path);
    }
}

fn global_cache() -> &'static Mutex<HashCache> {
    static CACHE: OnceLock<Mutex<HashCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashCache::default()))
}

/// 聚合目录的 (mtime_ns, 总字节数, 文件数)，作为缓存失效键。
/// 仅读取元数据，不读取文件内容，成本远低于递归 SHA-256。
fn dir_meta(dir: &Path) -> (u64, u64, u64) {
    let mut mtime_ns = 0u64;
    let mut size = 0u64;
    let mut count = 0u64;

    fn walk(dir: &Path, mtime_ns: &mut u64, size: &mut u64, count: &mut u64) {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if is_hash_ignored_name(&name_str) {
                    continue;
                }
                if let Ok(m) = entry.metadata() {
                    // F4：entry.metadata() 是 lstat 语义（不跟随链接），而
                    // hash_dir_recursive 的 is_dir()/read 会穿透链接读取目标内容。
                    // 若这里不跟随，链接目标的任何改动都不影响三元组 → 缓存永久陈旧。
                    // 因此对 symlink 条目显式跟随：目录按目录递归、文件按目标统计。
                    if m.file_type().is_symlink() {
                        match fs::metadata(&p) {
                            Ok(target_meta) if target_meta.is_dir() => {
                                walk(&p, mtime_ns, size, count);
                            }
                            Ok(target_meta) => {
                                *count += 1;
                                *size += target_meta.len();
                                if let Ok(modified) = target_meta.modified() {
                                    let ns = modified
                                        .duration_since(std::time::UNIX_EPOCH)
                                        .map(|d| d.as_nanos() as u64)
                                        .unwrap_or(0);
                                    if ns > *mtime_ns {
                                        *mtime_ns = ns;
                                    }
                                }
                            }
                            // 悬空链接：hash_dir_recursive 同样读不到内容，两边一致跳过
                            Err(_) => {}
                        }
                        continue;
                    }
                    if m.is_dir() {
                        walk(&p, mtime_ns, size, count);
                    } else {
                        *count += 1;
                        *size += m.len();
                        if let Ok(modified) = m.modified() {
                            let ns = modified
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_nanos() as u64)
                                .unwrap_or(0);
                            if ns > *mtime_ns {
                                *mtime_ns = ns;
                            }
                        }
                    }
                }
            }
        }
    }

    walk(dir, &mut mtime_ns, &mut size, &mut count);
    (mtime_ns, size, count)
}

/// 从缓存取哈希；未命中则计算真哈希并写回缓存。调用方负责在结束时 save_hash_cache。
pub fn dir_hash_into(cache: &mut HashCache, dir: &Path) -> String {
    if !dir.exists() {
        return String::new();
    }
    let (mtime_ns, size, count) = dir_meta(dir);
    let key = dir.to_string_lossy().to_string();
    if let Some((cm, cs, cc, hash)) = cache.entries.get(&key) {
        if *cm == mtime_ns && *cs == size && *cc == count {
            return hash.clone();
        }
    }
    let hash = dir_hash(dir);
    cache.entries.insert(key, (mtime_ns, size, count, hash.clone()));
    hash
}

/// ⚠ 本忽略列表是 v0.4「项目 copy-first 模型」的地基，改动会静默破坏：
/// D2/D3——并入库默认保留项目文件、项目目录内不写 `.vibe-origin.json`
/// （溯源只留库内）：「库内有 origin 文件、项目副本没有」两侧哈希必须相等，
/// copy-first 幂等（sync_library_to_project 的「副本一致 → no-op」）与漂移
/// 检测才成立；`.git` 忽略同理保证项目副本带 git 元数据时仍可判等。
/// 新增任何 vibe 状态文件都必须同步加入本列表 + `copy_skill_dir_all` 的跳过列表。
///
/// `__pycache__` 是 Python 脚本运行时自己生成的字节码缓存：技能被调用过、或副本被
/// 分发到项目后跑过一次，就会出现。它随「哪一侧跑过」而不同，不是技能内容 ——
/// 不忽略会造成两类误报（实机 aws-assistant 已撞上）：插件页拿库内哈希与插件缓存
/// 比较时谎报「有更新」/红标，项目 copy-first 的漂移检测谎报「副本已漂移」。
fn is_hash_ignored_name(name: &str) -> bool {
    matches!(
        name,
        ".git" | ".vibe-origin.json" | ".vibe-origin" | ".vibe-hash-cache.json" | "__pycache__"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_dir() -> std::path::PathBuf {
        // 并发用例可能在同一时钟粒度内取到相同 nanos，此时 remove_dir_all 会删掉
        // 另一个用例的目录（File::create 报 NotFound）；加序号保证路径唯一。
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let base = std::env::temp_dir().join(format!(
            "qs_hash_test_{}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let f = base.join("SKILL.md");
        let mut w = std::fs::File::create(&f).unwrap();
        w.write_all(b"name: x\ndescription: y\n").unwrap();
        base
    }

    #[test]
    fn cache_reuses_hash_when_unchanged() {
        let dir = make_dir();
        let mut cache = HashCache::default();
        let h1 = dir_hash_into(&mut cache, &dir);
        // 第二次：三元组未变，应返回相同哈希且不再新增条目
        let h2 = dir_hash_into(&mut cache, &dir);
        assert_eq!(h1, h2);
        assert_eq!(cache.entries.len(), 1);

        // 修改内容后三元组变化（mtime/size），应计算新哈希
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let f = dir.join("SKILL.md");
        let mut w = std::fs::File::create(&f).unwrap();
        w.write_all(b"name: x\ndescription: changed\n").unwrap();
        let h3 = dir_hash_into(&mut cache, &dir);
        assert_ne!(h1, h3);
        assert_eq!(cache.entries.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn library_with_origin_equals_project_copy_without_origin() {
        // v0.4 copy-first 幂等地基：库内写 .vibe-origin.json、项目副本不写 → 判等
        let a = make_dir();
        std::fs::write(a.join(".vibe-origin.json"), b"{\"method\":\"git\"}").unwrap();
        std::fs::create_dir_all(a.join(".vibe-origin")).unwrap();
        std::fs::write(a.join(".vibe-origin").join("x.json"), b"{}").unwrap();
        let b = make_dir();
        assert_eq!(dir_hash(&a), dir_hash(&b));
        // 真实内容差异仍可检出
        std::fs::write(b.join("extra.md"), b"drift").unwrap();
        assert_ne!(dir_hash(&a), dir_hash(&b));
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn hash_ignores_git_metadata() {
        let dir = make_dir();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join(".git").join("HEAD"), b"ref: refs/heads/main").unwrap();

        let h1 = dir_hash(&dir);
        std::fs::write(dir.join(".git").join("HEAD"), b"ref: refs/heads/dev").unwrap();
        let h2 = dir_hash(&dir);

        assert_eq!(h1, h2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hash_ignores_python_runtime_cache() {
        // 实机场景：库内副本跑过 Python（有 __pycache__），插件缓存没跑过 → 内容判等
        let dir = make_dir();
        let h1 = dir_hash(&dir);
        std::fs::create_dir_all(dir.join("__pycache__")).unwrap();
        std::fs::write(dir.join("__pycache__").join("x.cpython-311.pyc"), b"bytecode").unwrap();
        assert_eq!(h1, dir_hash(&dir));
        // 真实内容变更仍可检出
        std::fs::write(dir.join("script.py"), b"print(1)").unwrap();
        assert_ne!(h1, dir_hash(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
