//! Auswertung von Befehlszeile und gemappten Dateien eines GPU-Prozesses:
//! Programmart (LM Studio, vLLM, …), geladenes Modell, Maskieren von Geheimnissen.

const MASK: &str = "•••";

/// Ersetzt Werte von Optionen wie `--api-key X`, `--hf-token=X` oder `FOO_SECRET=X`.
/// Verglichen werden ganze Namensteile, damit `--max-tokens` oder `--tokenizer` bleiben.
pub fn redact(args: &[String]) -> Vec<String> {
    let mut mask_next = false;
    args.iter()
        .map(|arg| {
            if mask_next && !arg.starts_with("--") {
                mask_next = false;
                return MASK.to_string();
            }
            mask_next = false;
            match arg.split_once('=') {
                Some((name, _)) if is_secret(name) => format!("{name}={MASK}"),
                Some(_) => arg.clone(),
                None => {
                    mask_next = arg.starts_with('-') && is_secret(arg);
                    arg.clone()
                }
            }
        })
        .collect()
}

fn is_secret(name: &str) -> bool {
    const WORDS: [&str; 9] = [
        "key",
        "keys",
        "apikey",
        "token",
        "secret",
        "password",
        "passwd",
        "auth",
        "credentials",
    ];
    name.split(['-', '_'])
        .any(|part| WORDS.iter().any(|w| part.eq_ignore_ascii_case(w)))
}

/// Programmart anhand der ersten Argumente (Programm, ggf. Skript/Modul).
pub fn detect_kind(args: &[String]) -> Option<&'static str> {
    const KINDS: [(&str, &str); 6] = [
        ("lmstudio", "LM Studio"),
        ("lm-studio", "LM Studio"),
        ("ollama", "Ollama"),
        ("vllm", "vLLM"),
        ("sglang", "SGLang"),
        ("llama-server", "llama.cpp"),
    ];
    let head = args
        .iter()
        .take(3)
        .map(|a| a.to_lowercase())
        .collect::<Vec<_>>()
        .join(" ");
    KINDS
        .iter()
        .find(|(needle, _)| head.contains(needle))
        .map(|(_, kind)| *kind)
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelRef {
    pub name: String,
    /// Herkunft, z. B. `unsloth/Qwen4-35B-A3B-GGUF`
    pub source: String,
}

/// Modell aus den gemappten Dateien, ersatzweise aus der Befehlszeile.
/// Sind mehrere Modelle geladen, wird die Anzahl der weiteren angehängt.
pub fn detect_model(files: &[String], args: &[String]) -> Option<ModelRef> {
    let mut models: Vec<ModelRef> = Vec::new();
    for m in files.iter().filter_map(|f| model_from_file(f)) {
        if !models.contains(&m) {
            models.push(m);
        }
    }
    if models.is_empty() {
        return model_from_args(args);
    }
    let more = models.len() - 1;
    let mut first = models.swap_remove(0);
    if more > 0 {
        first.name.push_str(&format!(" +{more}"));
    }
    Some(first)
}

fn model_from_file(path: &str) -> Option<ModelRef> {
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();

    // Hugging-Face-Cache: …/models--org--name/{blobs,snapshots}/…
    if let Some(repo) = parts.iter().find_map(|s| s.strip_prefix("models--")) {
        let source = repo.replace("--", "/");
        let name = source.rsplit('/').next()?.to_string();
        return Some(ModelRef { name, source });
    }

    let (file, dirs) = parts.split_last()?;
    // Bild-Projektor gehört zum eigentlichen Modell.
    if file.to_lowercase().starts_with("mmproj") {
        return None;
    }
    let stem = strip_shard(
        file.strip_suffix(".gguf")
            .or_else(|| file.strip_suffix(".safetensors"))?,
    );
    let source = dirs[dirs.len().saturating_sub(2)..].join("/");
    // Generische Dateinamen sagen nichts aus → Ordnername.
    let generic = [
        "model",
        "pytorch_model",
        "diffusion_pytorch_model",
        "consolidated",
    ];
    let name = match dirs.last() {
        Some(dir) if generic.contains(&stem) => dir,
        _ => stem,
    };
    Some(ModelRef {
        name: name.to_string(),
        source,
    })
}

/// `foo-00001-of-00002` → `foo`
fn strip_shard(stem: &str) -> &str {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if let Some((head, total)) = stem.rsplit_once("-of-")
        && let Some((base, index)) = head.rsplit_once('-')
        && digits(total)
        && digits(index)
    {
        return base;
    }
    stem
}

fn model_from_args(args: &[String]) -> Option<ModelRef> {
    let value = args.iter().enumerate().find_map(|(i, a)| {
        let next = || args.get(i + 1).map(String::as_str);
        match a.as_str() {
            "--model" | "--model-path" => next(),
            // `python -m modul` ist kein Modell.
            "-m" => next().filter(|v| v.ends_with(".gguf")),
            _ => a
                .strip_prefix("--model=")
                .or_else(|| a.strip_prefix("--model-path=")),
        }
    })?;
    // Ollama-Blobs haben nur einen Hash als Namen.
    if value.is_empty() || value.starts_with('-') || value.contains("sha256-") {
        return None;
    }
    if let Some(m) = model_from_file(value) {
        return Some(m);
    }
    let value = value.trim_end_matches('/');
    Some(ModelRef {
        name: value.rsplit('/').next()?.to_string(),
        source: value.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn redacts_secrets_only() {
        let out = redact(&v(&[
            "srv",
            "--api-key",
            "abc",
            "--hf-token=xyz",
            "WANDB_API_KEY=1",
            "--max-tokens",
            "4096",
            "--tokenizer",
            "t",
        ]));
        assert_eq!(
            out.join(" "),
            "srv --api-key ••• --hf-token=••• WANDB_API_KEY=••• --max-tokens 4096 --tokenizer t"
        );
    }

    #[test]
    fn gguf_shards_are_one_model() {
        let dir = "/mnt/models/unsloth/Qwen4-35B-A3B-GGUF";
        let files = [
            format!("{dir}/Qwen4-35B-A3B-UD-Q8_K_XL-00001-of-00002.gguf"),
            format!("{dir}/Qwen4-35B-A3B-UD-Q8_K_XL-00002-of-00002.gguf"),
            format!("{dir}/mmproj-BF16.gguf"),
        ];
        let m = detect_model(&files, &[]).unwrap();
        assert_eq!(m.name, "Qwen4-35B-A3B-UD-Q8_K_XL");
        assert_eq!(m.source, "unsloth/Qwen4-35B-A3B-GGUF");
    }

    #[test]
    fn safetensors_and_hf_cache() {
        let m = detect_model(
            &v(&["/data/org/my-model/model-00001-of-00003.safetensors"]),
            &[],
        );
        assert_eq!(m.unwrap().name, "my-model");
        let m = detect_model(
            &v(&[
                "/h/.cache/huggingface/hub/models--openai--whisper-large-v3/blobs/abc",
                "/data/org/other/model.safetensors",
            ]),
            &[],
        )
        .unwrap();
        assert_eq!(m.name, "whisper-large-v3 +1");
        assert_eq!(m.source, "openai/whisper-large-v3");
    }

    #[test]
    fn model_from_command_line() {
        let m = detect_model(&[], &v(&["vllm", "serve", "--model", "Qwen/Qwen3-8B"]));
        assert_eq!(m.unwrap().name, "Qwen3-8B");
        assert_eq!(
            detect_model(&[], &v(&["python", "-m", "http.server"])),
            None
        );
        let ollama = v(&["ollama", "runner", "--model", "/x/blobs/sha256-ab"]);
        assert_eq!(detect_model(&[], &ollama), None);
        assert_eq!(detect_kind(&ollama), Some("Ollama"));
    }
}
