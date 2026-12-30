use std::time::Duration;

use rucher_providers::{MAX_STDERR_LINE_CHARS, SupervisedChild};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

const HELPER: &str = env!("CARGO_BIN_EXE_rucher-supervise-helper");

fn helper_args(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

#[tokio::test]
async fn shutdown_kills_process_tree_and_closes_inherited_stdout() {
    let (supervisor, pipes) =
        SupervisedChild::spawn(HELPER, &helper_args(&["spawn-child", "30000"]), None)
            .await
            .expect("spawn helper");
    let mut stdout = BufReader::new(pipes.stdout);
    let mut line = String::new();

    // Le helper attend le « go » avant de lancer le petit-enfant : le Job Object
    // (Windows) ou le groupe de process (Unix) est déjà configuré à ce stade.
    tokio::time::timeout(Duration::from_secs(5), stdout.read_line(&mut line))
        .await
        .expect("timeout ready")
        .expect("read ready");
    assert_eq!(line.trim(), "ready");

    let mut stdin = pipes.stdin;
    stdin.write_all(b"go\n").await.unwrap();
    stdin.flush().await.unwrap();
    line.clear();
    tokio::time::timeout(Duration::from_secs(5), stdout.read_line(&mut line))
        .await
        .expect("timeout grandchild")
        .expect("read grandchild");
    assert!(
        line.trim().starts_with("grandchild "),
        "ligne inattendue: {line:?}"
    );

    let started = std::time::Instant::now();
    supervisor
        .shutdown(Duration::from_secs(1))
        .await
        .expect("shutdown");
    assert!(started.elapsed() < Duration::from_secs(5));

    // Le petit-enfant hérite de stdout : sans kill de l'arbre, le pipe resterait
    // ouvert 30 s et cette lecture n'atteindrait pas EOF.
    let mut rest = String::new();
    tokio::time::timeout(Duration::from_secs(3), stdout.read_to_string(&mut rest))
        .await
        .expect("le pipe stdout doit atteindre EOF après le kill de l'arbre")
        .expect("read to EOF");
    assert!(rest.trim().is_empty());
}

#[tokio::test]
async fn stderr_is_captured_truncated_and_bounded() {
    let (supervisor, _pipes) =
        SupervisedChild::spawn(HELPER, &helper_args(&["stderr", "260"]), None)
            .await
            .expect("spawn helper");
    let buffer = supervisor.stderr();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while buffer.len() < rucher_providers::MAX_STDERR_LINES {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timeout capture stderr ({} lignes)",
            buffer.len()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let lines = buffer.lines();
    assert_eq!(lines.len(), rucher_providers::MAX_STDERR_LINES);
    // Les 260 lignes dépassent l'anneau de 200 : les premières ont été évincées.
    assert!(
        lines.iter().all(|line| line.starts_with("ligne-")),
        "seules les dernières lignes doivent rester"
    );
    assert!(!lines.iter().any(|line| line == "ligne-0"));
    assert!(lines.iter().all(|line| !line.contains('\n')));
}

#[tokio::test]
async fn long_stderr_lines_are_truncated() {
    let (supervisor, _pipes) = SupervisedChild::spawn(HELPER, &helper_args(&["stderr", "1"]), None)
        .await
        .expect("spawn helper");
    let buffer = supervisor.stderr();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while buffer.is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "timeout stderr");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let line = &buffer.lines()[0];
    assert!(line.starts_with("ligne-longue-"));
    assert!(line.ends_with('…'));
    assert_eq!(line.chars().count(), MAX_STDERR_LINE_CHARS + 1);
}

#[tokio::test]
async fn stderr_sink_receives_lines_live() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let (supervisor, _pipes) = SupervisedChild::spawn_with_stderr_sink(
        HELPER,
        &helper_args(&["stderr", "3"]),
        None,
        Some(tx),
    )
    .await
    .expect("spawn helper");
    let mut lines = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while lines.len() < 3 {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "timeout stderr sink: {lines:?}");
        let line = tokio::time::timeout(remaining, rx.recv())
            .await
            .expect("timeout stderr sink")
            .expect("canal stderr fermé");
        lines.push(line);
    }
    assert!(lines[0].starts_with("ligne-longue-"));
    assert_eq!(lines[0].chars().count(), MAX_STDERR_LINE_CHARS + 1);
    assert_eq!(lines[1], "ligne-1");
    assert_eq!(lines[2], "ligne-2");
    supervisor
        .shutdown(Duration::from_secs(1))
        .await
        .expect("shutdown");
}

#[tokio::test]
async fn spawn_missing_binary_reports_unavailable() {
    let result = SupervisedChild::spawn("rucher-binaire-inexistant-xyz", &[], None).await;
    assert!(result.is_err());
}

#[tokio::test]
async fn graceful_wait_returns_when_child_exits_by_itself() {
    let (supervisor, _pipes) = SupervisedChild::spawn(HELPER, &helper_args(&["sleep", "10"]), None)
        .await
        .expect("spawn helper");
    let started = std::time::Instant::now();
    supervisor
        .shutdown(Duration::from_secs(2))
        .await
        .expect("shutdown");
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn antigravity_provider_spawns_helper_with_default_acp_args_and_usage() {
    use rucher_protocol::{RunId, RuntimeMode, ThreadId, Usage};
    use rucher_providers::{
        AcpProvider, Provider as _, ProviderEvent, StartSessionParams, TurnPrompt,
    };
    use tokio::sync::mpsc;

    let provider = AcpProvider::antigravity(HELPER, Vec::new());
    let info = provider.info();
    assert_eq!(info.id, "antigravity");
    assert!(info.available, "{:?}", info.detail);
    assert_eq!(info.capabilities.models[0].id, "antigravity-default");

    let dir = tempfile::TempDir::new().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = provider
        .start_session(
            StartSessionParams {
                thread_id: ThreadId::new(),
                run_id: RunId::new(),
                cwd: dir.path().to_path_buf(),
                model_id: "antigravity-default".to_owned(),
                model_variant: None,
                runtime_mode: RuntimeMode::AutoAcceptEdits,
                resume_id: None,
            },
            tx,
        )
        .await
        .expect("start_session via helper ACP (args par défaut ['acp'])");
    assert_eq!(session.resume_id().as_deref(), Some("helper-session"));
    session.send_turn(TurnPrompt::text("ping")).await.unwrap();

    let mut deltas = Vec::new();
    let mut completed = None;
    let collect = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = rx.recv().await {
            match event {
                ProviderEvent::TextDelta(text) => deltas.push(text),
                ProviderEvent::TurnCompleted { usage } => {
                    completed = Some(usage);
                    break;
                }
                ProviderEvent::TurnFailed { message } => panic!("tour échoué: {message}"),
                _ => {}
            }
        }
    })
    .await;
    assert!(collect.is_ok(), "timeout tour helper ACP");
    assert_eq!(deltas, vec!["OK".to_owned()]);
    assert_eq!(
        completed,
        Some(Some(Usage {
            input_tokens: 3,
            output_tokens: 1
        }))
    );
    session.shutdown().await.unwrap();
}
