//! Queue integration and scorer fault injection, using oracle proposals only as test fixtures.

#[tokio::test]
#[ignore = "needs PostgreSQL and ORBITBENCH_DATABASE_URL naming a disposable benchmark database"]
async fn extraction_trial_preflights_and_scores_validator_rejections() -> anyhow::Result<()> {
    let url = std::env::var("ORBITBENCH_DATABASE_URL")?;
    let root = std::env::temp_dir().join(format!("orbitbench-extraction-{}", uuid::Uuid::now_v7()));
    orbitbench::extraction::prepare(&url, 42, 8, &root).await?;
    let manifest = root.join("manifest.json");
    let gold: serde_json::Value = serde_json::from_slice(&std::fs::read(&manifest)?)?;
    let mut tasks = gold["tasks"].as_array().unwrap().clone();
    let n: usize = tasks.iter().map(|t| t["claims"].as_array().unwrap().len()).sum();
    assert!(n > 0);
    let first = tasks
        .iter_mut()
        .find(|t| !t["claims"].as_array().unwrap().is_empty())
        .unwrap();
    let claims = first["claims"].as_array_mut().unwrap();
    let valid = claims[0].clone();
    claims[0]["quotes"][0]["text"] = "a quote never present in the evidence".into();
    claims.push(valid);
    let responses = root.join("responses.json");
    let mut payload = serde_json::json!({"extractor":"oracle test fixture, not an AI trial", "notes":"validator fault injection", "tasks":tasks});
    // Missing task must fail without consuming anything.
    let removed = payload["tasks"].as_array_mut().unwrap().pop().unwrap();
    std::fs::write(&responses, serde_json::to_vec(&payload)?)?;
    let report = root.join("report.json");
    assert!(
        orbitbench::extraction::evaluate(&url, &manifest, &responses, &report)
            .await
            .is_err()
    );
    assert!(!report.exists());
    payload["tasks"].as_array_mut().unwrap().push(removed);
    std::fs::write(&responses, serde_json::to_vec(&payload)?)?;
    orbitbench::extraction::evaluate(&url, &manifest, &responses, &report).await?;
    let result: serde_json::Value = serde_json::from_slice(&std::fs::read(&report)?)?;
    assert_eq!(result["complete"], true);
    assert_eq!(result["counts"]["gold"], n);
    assert_eq!(result["counts"]["proposed"], n + 1);
    assert_eq!(result["counts"]["rejected"], 1);
    assert_eq!(result["counts"]["accepted_correct"], n);
    assert_eq!(result["accepted_recall"], 1.0);
    let comparison = &result["recall_comparison"];
    // Counts for the seed-42 sample of eight conversations; they change when the generator does.
    assert_eq!(comparison["eligible_questions"], 14, "{comparison:#}");
    assert_eq!(comparison["excluded_questions"], 169);
    for arm in ["oracle", "connected_ai"] {
        assert!(comparison[arm].as_str().unwrap().contains("| Semantic | 1 | 1.000"));
    }
    // A consumed trial cannot silently score itself again.
    assert!(
        orbitbench::extraction::evaluate(&url, &manifest, &responses, &root.join("retry.json"))
            .await
            .is_err()
    );
    std::fs::remove_dir_all(root)?;
    Ok(())
}
