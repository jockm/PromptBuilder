use ignore::WalkBuilder;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct TreeNode {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub approx_tokens: usize,
    pub children: Vec<TreeNode>,
}

impl TreeNode {
    pub fn build(root: &Path) -> Vec<TreeNode> {
        let mut root_children: Vec<TreeNode> = Vec::new();

        let walker = WalkBuilder::new(root)
            .hidden(true)
            .git_ignore(true)
            .git_global(true)
            .git_exclude(true)
            .require_git(false)
            .filter_entry(|e| {
                let name = e.file_name().to_string_lossy();
                name != ".git" && name != "target" && name != "node_modules"
            })
            .build();

        for entry in walker.flatten() {
            let path = entry.path();
            if path == root {
                continue;
            }
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            let approx_tokens = if is_dir {
                0
            } else {
                fs::metadata(path).map(|m| (m.len() as usize) / 4).unwrap_or(0)
            };

            let comps: Vec<String> = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().to_string())
                .collect();
            insert_path(&mut root_children, root, &comps, is_dir, approx_tokens);
        }

        sort_tree(&mut root_children);
        root_children
    }
}

fn insert_path(
    nodes: &mut Vec<TreeNode>,
    parent_path: &Path,
    comps: &[String],
    is_dir: bool,
    approx_tokens: usize,
) {
    let Some((first, rest)) = comps.split_first() else {
        return;
    };
    let cur_path = parent_path.join(first);

    if rest.is_empty() {
        if !nodes.iter().any(|n| n.name == *first && n.is_dir == is_dir) {
            nodes.push(TreeNode {
                name: first.clone(),
                path: cur_path,
                is_dir,
                approx_tokens,
                children: Vec::new(),
            });
        }
    } else {
        let pos = if let Some(idx) = nodes.iter().position(|n| n.name == *first && n.is_dir) {
            idx
        } else {
            nodes.push(TreeNode {
                name: first.clone(),
                path: cur_path.clone(),
                is_dir: true,
                approx_tokens: 0,
                children: Vec::new(),
            });
            nodes.len() - 1
        };
        insert_path(&mut nodes[pos].children, &cur_path, rest, is_dir, approx_tokens);
    }
}

fn sort_tree(nodes: &mut Vec<TreeNode>) {
    nodes.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    for node in nodes.iter_mut() {
        if node.is_dir {
            sort_tree(&mut node.children);
        }
    }
}
