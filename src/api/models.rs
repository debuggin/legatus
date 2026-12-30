//! Share model discovery across holders using the provider's base URL, independent of task or key.
use std::fs::{self, File, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use super::{Api, network};
use crate::Result;

#[derive(Serialize, Deserialize)]
pub(super) struct Model {
    pub id: String,
    pub context_length: Option<u64>,
    pub context_window: Option<u64>,
    pub max_input_tokens: Option<u64>,
    pub max_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub max_completion_tokens: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct Models {
    data: Vec<Model>,
    #[serde(default, skip_serializing)]
    has_more: bool,
    #[serde(skip_serializing)]
    last_id: Option<String>,
}

fn cached(path: &Path) -> Option<Models> {
    let file = File::open(path).ok()?;
    let age = file.metadata().ok()?.modified().ok()?.elapsed().ok()?;
    if age >= Duration::from_mins(5) {
        return None;
    }
    serde_json::from_reader(file).ok()
}

// The file lock is released by Windows even on a crash. Block only a helper thread so stop
// still ends this holder while a different holder waits for the server.
async fn lock(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path)?;
    let (send, receive) = oneshot::channel();
    std::thread::Builder::new().spawn(move || {
        let _ = send.send(file.lock().map(|()| file));
    })?;
    receive.await.map_err(io::Error::other)?
}

impl Api {
    pub(super) async fn model(&mut self, name: Option<&str>) -> Result<Model> {
        let mut hash = DefaultHasher::new();
        self.provider.url.hash(&mut hash);
        let path = self.provider.home.join(format!("{:016x}.models", hash.finish()));
        let failed = |why| format!("model cache: {why}");
        let _lock = lock(&path.with_extension("lock")).await.map_err(failed)?;
        let known = cached(&path).filter(|list| name.is_none_or(|id| list.data.iter().any(|m| m.id == id)));
        let list = if let Some(list) = known {
            list
        } else {
            let url = format!("{}/models", self.provider.url);
            let response = self.send(self.client.get(&url)).await?;
            let mut list: Models = response.json().await.map_err(network)?;
            let mut cursors = std::collections::HashSet::new();
            while self.provider.anthropic && list.has_more {
                let after = list.last_id.take().filter(|id| cursors.insert(id.clone())).ok_or("invalid models cursor")?;
                let response = self.send(self.client.get(&url).query(&[("after_id", after)])).await?;
                let page: Models = response.json().await.map_err(network)?;
                list.data.extend(page.data);
                list.has_more = page.has_more;
                list.last_id = page.last_id;
            }
            if list.data.iter().any(|m| m.id.contains(&self.provider.key)) {
                return Err("invalid model id".into());
            }
            let new = path.with_extension("models.new");
            fs::write(&new, serde_json::to_vec(&list).expect("model metadata is JSON")).map_err(failed)?;
            fs::rename(new, path).map_err(failed)?;
            list
        };
        let mut models = list.data;
        let index = match name {
            Some(id) => models.iter().position(|model| model.id == id),
            None if models.len() == 1 => Some(0),
            None => None,
        }
        .ok_or_else(|| {
            let names = models.iter().map(|model| model.id.as_str()).collect::<Vec<_>>().join(", ");
            format!("choose a model with --model from: {names}")
        })?;
        Ok(models.swap_remove(index))
    }
}
