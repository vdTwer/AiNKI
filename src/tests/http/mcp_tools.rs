//! Every MCP tool and prompt, called over HTTP the way Claude calls them,
//! with the permissions a token can have.

use super::*;
use serde_json::{Value, json};

/// One JSON-RPC call to `/mcp`.
async fn rpc(
    app: &Arc<App>,
    token: &str,
    method: &str,
    params: Value,
) -> Value {
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let res = send(
        app,
        Request::post("/mcp")
            .header(header::HOST, "cards.example.com")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json, text/event-stream")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::from(body.to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "{method}");
    serde_json::from_str(&text(res).await).unwrap()
}

/// The words agents read are the app's: no key of an answer says card or
/// deck (the text people wrote may, and is left alone).
fn assert_spoken(v: &Value, tool: &str) {
    match v {
        Value::Object(m) => {
            for (k, v) in m {
                assert!(
                    !k.contains("card") && !k.contains("deck"),
                    "{tool} answers with the key {k}"
                );
                assert_spoken(v, tool);
            }
        }
        Value::Array(a) => a.iter().for_each(|v| assert_spoken(v, tool)),
        _ => {}
    }
}

/// Call a tool. `Err` holds the message an agent would see.
async fn call(
    app: &Arc<App>,
    token: &str,
    name: &str,
    args: Value,
) -> Result<Value, String> {
    let v = rpc(
        app,
        token,
        "tools/call",
        json!({ "name": name, "arguments": args }),
    )
    .await;
    if let Some(e) = v.get("error") {
        return Err(e["message"].as_str().unwrap_or_default().to_string());
    }
    let item = &v["result"]["content"][0];
    if item["type"] == "image" {
        return Ok(item.clone());
    }
    let content =
        item["text"].as_str().unwrap_or_else(|| panic!("{name}: {v}"));
    if v["result"]["isError"] == true {
        return Err(content.to_string());
    }
    // Most tools answer with JSON; a few (the guide, the CSV export) with
    // plain text.
    let v = serde_json::from_str(content)
        .unwrap_or_else(|_| Value::String(content.to_string()));
    assert_spoken(&v, name);
    Ok(v)
}

async fn ok(app: &Arc<App>, token: &str, name: &str, args: Value) -> Value {
    call(app, token, name, args)
        .await
        .unwrap_or_else(|e| panic!("{name} failed: {e}"))
}

async fn list_tools(app: &Arc<App>, token: &str) -> Vec<Value> {
    rpc(app, token, "tools/list", json!({})).await["result"]["tools"]
        .as_array()
        .unwrap()
        .clone()
}

async fn token(app: &Arc<App>, a: &Access) -> String {
    app.create_token(a.user_id(), "claude", true, true, None).await.unwrap().1
}

fn png_base64() -> String {
    use base64::Engine;
    let img = image::RgbImage::from_fn(6, 4, |x, _| {
        image::Rgb([u8::try_from(x * 40).unwrap(), 120, 200])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    base64::engine::general_purpose::STANDARD.encode(out.into_inner())
}

fn ids(v: &Value) -> Vec<i64> {
    v.as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect()
}

const TOOLS: &[&str] = &[
    "get_overview",
    "guide",
    "list_namespaces",
    "update_namespace",
    "merge_namespaces",
    "delete_namespace",
    "list_questions",
    "get_question",
    "add_questions",
    "update_question",
    "delete_questions",
    "set_questions_suspended",
    "reset_questions",
    "split_question",
    "list_open_questions",
    "answer_open_question",
    "drop_open_question",
    "list_docs",
    "get_doc",
    "create_doc",
    "update_doc",
    "delete_doc",
    "upload_image",
    "get_image",
    "get_next_question",
    "answer_question",
    "undo_last_answer",
    "get_stats",
    "get_insights",
    "get_coach_advice",
    "list_questions_needing_attention",
    "dismiss_question_flag",
    "set_question_settings",
    "get_workload",
    "optimize_fsrs",
    "import_csv",
    "import_apkg",
    "export_namespace_csv",
    "share_namespace",
    "list_shares",
    "accept_share",
    "decline_share",
    "cancel_share",
];

#[tokio::test]
async fn every_tool_speaks_the_apps_words() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let t = token(&app, &a).await;
    let tools = list_tools(&app, &t).await;
    let mut names: Vec<&str> =
        tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort_unstable();
    let mut expected = TOOLS.to_vec();
    expected.sort_unstable();
    assert_eq!(names, expected, "the tools are exactly these");
    for t in &tools {
        let name = t["name"].as_str().unwrap();
        let schema = t["inputSchema"].to_string();
        let description = t["description"].as_str().unwrap_or_default();
        assert!(!description.is_empty(), "{name} has no description");
        assert_eq!(t["inputSchema"]["type"], "object", "{name}");
        for word in ["card", "deck"] {
            assert!(
                !description.to_lowercase().contains(word),
                "{name}'s description says {word}: {description}"
            );
            assert!(
                !schema.to_lowercase().contains(word),
                "{name}'s parameters say {word}: {schema}"
            );
        }
    }
    let info =
        rpc(&app, &t, "initialize", json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }))
            .await;
    let instructions = info["result"]["instructions"].as_str().unwrap();
    for must in ["get_overview", "guide", "namespace", "open question", "doc"] {
        assert!(instructions.contains(must), "instructions lack {must}");
    }
    assert!(!instructions.contains("deck") && !instructions.contains("card"));
}

#[tokio::test]
async fn the_guide_teaches_each_part_of_the_flow() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let t = token(&app, &a).await;
    for (topic, must) in [
        ("flow", "repair"),
        ("writing", "{{"),
        ("docs", "[!question]"),
        ("studying", "first_look"),
        ("improving", "list_questions_needing_attention"),
    ] {
        let text = ok(&app, &t, "guide", json!({ "topic": topic })).await;
        let text = text.as_str().unwrap();
        assert!(text.contains(must), "guide {topic} lacks {must}");
        assert!(
            !text.contains("deck") && !text.contains(" card"),
            "guide {topic} uses the old words"
        );
    }
    let e = call(&app, &t, "guide", json!({ "topic": "nonsense" }))
        .await
        .unwrap_err();
    assert!(e.contains("flow"), "a wrong topic names the right ones: {e}");
}

#[tokio::test]
async fn prompts_start_each_kind_of_work() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let t = token(&app, &a).await;
    let listed = rpc(&app, &t, "prompts/list", json!({})).await;
    let mut names: Vec<&str> = listed["result"]["prompts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["ask", "capture", "checkup", "grow", "start", "study"]);
    for (name, args, must) in [
        ("start", json!({}), "get_overview"),
        ("study", json!({ "namespace": "Biology" }), "Biology"),
        ("capture", json!({ "source": "RFC 9293" }), "RFC 9293"),
        (
            "ask",
            json!({ "question": "Why is the sky blue?" }),
            "Why is the sky blue?",
        ),
        ("grow", json!({}), "list_open_questions"),
        ("checkup", json!({}), "get_insights"),
    ] {
        let got = rpc(
            &app,
            &t,
            "prompts/get",
            json!({ "name": name, "arguments": args }),
        )
        .await;
        let text = got["result"]["messages"][0]["content"]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{name}: {got}"));
        assert!(text.contains(must), "prompt {name} lacks {must}: {text}");
    }
}

#[tokio::test]
async fn an_agent_can_run_a_whole_session() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    app.create_user("anna", "password123", "UTC").await.unwrap();
    let anna = app.find_user("anna").await.unwrap();
    let t = token(&app, &a).await;
    let t = t.as_str();

    let overview = ok(&app, t, "get_overview", json!({})).await;
    assert_eq!(overview["permissions"]["all_namespaces"], true);
    assert_eq!(overview["questions_due_now"], 0);
    assert!(
        overview["next_steps"].as_array().is_some_and(|s| !s.is_empty()),
        "a new account is told where to begin: {overview}"
    );

    // Questions, an image and a cloze; writing into a path makes the
    // namespace. A bad question is reported, not fatal.
    let image =
        ok(&app, t, "upload_image", json!({ "data_base64": format!("data:image/png;base64,{}", png_base64()) })).await;
    let image_id = image["image_id"].as_str().unwrap();
    assert_eq!(
        (image["width"].as_i64(), image["height"].as_i64()),
        (Some(6), Some(4))
    );
    let got = ok(&app, t, "get_image", json!({ "image_id": image_id })).await;
    assert_eq!(got["mimeType"], "image/png");
    let made = ok(
        &app,
        t,
        "add_questions",
        json!({ "namespace": " Languages :: Spanish ", "questions": [
            { "front": "hablar", "back": "to speak", "front_image_id": image_id },
            { "front": "comer", "back": "to eat" },
            { "front": "Three verbs", "back": "- {{ser}}\n- {{estar}}\n- {{ir}}" },
            { "front": "", "back": "no front" },
            { "front": "Why is Spanish spelling so regular?" },
        ] }),
    )
    .await;
    assert_eq!(made["namespace"], "Languages::Spanish", "the path is tidied");
    assert_eq!(made["added"], 3);
    assert_eq!(made["open_question_ids"].as_array().unwrap().len(), 1);
    assert_eq!(made["errors"].as_array().unwrap().len(), 1);
    let ids = ids(&made["question_ids"]);
    let again = ok(
        &app,
        t,
        "add_questions",
        json!({ "namespace": "languages::spanish", "questions": [{ "front": "vivir", "back": "to live" }] }),
    )
    .await;
    assert_eq!(
        again["namespace"], "Languages::Spanish",
        "the same path finds the same namespace"
    );
    let spaces = ok(&app, t, "list_namespaces", json!({})).await;
    assert_eq!(spaces.as_array().unwrap().len(), 1);
    assert_eq!(spaces[0]["namespace"], "Languages::Spanish");
    assert_eq!(spaces[0]["open_questions"], 1);

    let renamed = ok(
        &app,
        t,
        "update_namespace",
        json!({ "namespace": "Languages::Spanish", "description": "Verbs I use" }),
    )
    .await;
    assert_eq!(renamed["description"], "Verbs I use");
    assert!(
        call(&app, t, "update_namespace", json!({ "namespace": "Nowhere" }))
            .await
            .unwrap_err()
            .contains("Nowhere"),
        "an unknown path is named back"
    );

    let listed = ok(
        &app,
        t,
        "list_questions",
        json!({ "namespace": "Languages::Spanish", "query": "comer" }),
    )
    .await;
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["questions"][0]["namespace"], "Languages::Spanish");
    let cloze =
        ok(&app, t, "get_question", json!({ "question_id": ids[2] })).await;
    assert_eq!(cloze["cloze"], true);
    assert_eq!(cloze["items"].as_array().unwrap().len(), 3);
    let edited = ok(
        &app,
        t,
        "update_question",
        json!({ "question_id": ids[1], "back": "to eat (lunch)" }),
    )
    .await;
    assert_eq!(edited["back"], "to eat (lunch)");

    // A study turn with a plain question and a cloze, then undo.
    let next = ok(&app, t, "get_next_question", json!({})).await;
    assert_eq!(next["done"], false);
    let first = next["question"]["id"].as_i64().unwrap();
    // A new question comes first with its answer, and 'seen' rates nothing.
    assert_eq!(next["question"]["first_look"], true);
    let seen = ok(
        &app,
        t,
        "answer_question",
        json!({ "question_id": first, "rating": "seen" }),
    )
    .await;
    assert_eq!(seen["seen"], true);
    let answered = ok(
        &app,
        t,
        "answer_question",
        json!({ "question_id": first, "rating": "good" }),
    )
    .await;
    assert!(answered["next_review_in"].is_string());
    assert!(answered.get("repair").is_none(), "no doc, nothing to reread");
    let undone = ok(&app, t, "undo_last_answer", json!({})).await;
    assert_eq!(
        (undone["undone"].clone(), undone["question_id"].clone()),
        (json!(true), json!(first))
    );
    let missed = ok(
        &app,
        t,
        "answer_question",
        json!({ "question_id": ids[2], "missed": [2] }),
    )
    .await;
    assert_eq!(missed["question_id"], ids[2]);
    let history = ok(
        &app,
        t,
        "get_question",
        json!({ "question_id": ids[2], "include_history": true }),
    )
    .await;
    assert_eq!(history["history"].as_array().unwrap().len(), 1);
    assert!(
        call(&app, t, "answer_question", json!({ "question_id": ids[0] }))
            .await
            .is_err(),
        "a rating or missed parts are needed"
    );

    let stats =
        ok(&app, t, "get_stats", json!({ "namespace": "Languages::Spanish" }))
            .await;
    assert_eq!(stats["reviews_today"], 1);
    ok(&app, t, "get_insights", json!({})).await;
    ok(&app, t, "get_coach_advice", json!({})).await;
    ok(
        &app,
        t,
        "list_questions_needing_attention",
        json!({ "namespace": "Languages::Spanish" }),
    )
    .await;
    assert!(
        call(
            &app,
            t,
            "dismiss_question_flag",
            json!({ "question_id": ids[0], "kind": "nonsense" })
        )
        .await
        .is_err()
    );
    ok(
        &app,
        t,
        "dismiss_question_flag",
        json!({ "question_id": ids[0], "kind": "leech" }),
    )
    .await;

    // Split a question in two; the original goes.
    let vivir = again["question_ids"][0].clone();
    let split = ok(
        &app,
        t,
        "split_question",
        json!({ "question_id": vivir, "questions": [{ "front": "vivir (1)", "back": "a" }, { "front": "vivir (2)", "back": "b" }] }),
    )
    .await;
    assert_eq!(split["question_ids"].as_array().unwrap().len(), 2);
    let e = call(&app, t, "get_question", json!({ "question_id": vivir }))
        .await
        .unwrap_err();
    assert!(!e.contains("card"), "errors speak the app's words: {e}");

    // Suspend, reset, delete.
    assert_eq!(
        ok(
            &app,
            t,
            "set_questions_suspended",
            json!({ "question_ids": [ids[1]], "suspended": true })
        )
        .await["suspended"],
        true
    );
    assert_eq!(
        ok(&app, t, "list_questions", json!({ "state": "suspended" })).await["total"],
        1
    );
    assert_eq!(
        ok(&app, t, "reset_questions", json!({ "question_ids": [ids[2]] }))
            .await["reset"],
        1
    );
    assert_eq!(
        ok(&app, t, "delete_questions", json!({ "question_ids": [ids[1]] }))
            .await["deleted"],
        1
    );

    // The workload table, for the whole account.
    let work = ok(&app, t, "get_workload", json!({ "days": 30 })).await;
    assert_eq!(work["days"], 30);
    assert!(work["options"].as_array().unwrap().len() >= 4);

    // Optimizing with almost no history is refused with the reason.
    let e = call(&app, t, "optimize_fsrs", json!({})).await.unwrap_err();
    assert!(e.contains("not enough review history"), "{e}");

    // CSV in (into a new path) and out, and an Anki package that isn't one.
    let imported = ok(
        &app,
        t,
        "import_csv",
        json!({ "namespace": "Languages::Numbers", "csv": "uno,one\ndos,two\n" }),
    )
    .await;
    assert_eq!(imported["questions_imported"], 2);
    let csv = ok(
        &app,
        t,
        "export_namespace_csv",
        json!({ "namespace": "Languages::Spanish" }),
    )
    .await;
    let csv = csv.as_str().unwrap();
    assert!(csv.starts_with("front,back\n") && csv.contains("hablar"), "{csv}");
    assert!(
        call(&app, t, "import_apkg", json!({ "data_base64": "%%%" }))
            .await
            .is_err(),
        "bad base64"
    );

    // Merging two namespaces into a new path.
    let merged = ok(
        &app,
        t,
        "merge_namespaces",
        json!({ "namespaces": ["Languages::Spanish", "Languages::Numbers"], "into": "Languages::All" }),
    )
    .await;
    assert_eq!(merged["namespace"], "Languages::All");
    assert!(merged["questions"].as_i64().unwrap() >= 2);

    // Sharing: offer, see it from both sides, take it back; offer again and
    // let the other account decline, then accept.
    let share = ok(
        &app,
        t,
        "share_namespace",
        json!({ "namespace": "Languages::Spanish", "user": anna.handle() }),
    )
    .await;
    let share_id = share["id"].as_i64().unwrap();
    assert_eq!(
        ok(
            &app,
            t,
            "list_shares",
            json!({ "namespace": "Languages::Spanish" })
        )
        .await["outgoing"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        ok(&app, t, "cancel_share", json!({ "share_id": share_id })).await["cancelled"],
        true
    );
    let share = ok(
        &app,
        t,
        "share_namespace",
        json!({ "namespace": "Languages::Spanish", "user": anna.handle() }),
    )
    .await;
    let anna_token = token(&app, &Access::web(anna.clone())).await;
    let incoming = ok(&app, &anna_token, "list_shares", json!({})).await;
    assert_eq!(incoming["incoming"][0]["id"], share["id"]);
    assert_eq!(incoming["incoming"][0]["namespace_name"], "Languages::Spanish");
    assert_eq!(
        ok(
            &app,
            &anna_token,
            "decline_share",
            json!({ "share_id": share["id"] })
        )
        .await["declined"],
        true
    );
    let share = ok(
        &app,
        t,
        "share_namespace",
        json!({ "namespace": "Languages::Spanish", "user": anna.handle() }),
    )
    .await;
    let copy = ok(
        &app,
        &anna_token,
        "accept_share",
        json!({ "share_id": share["id"] }),
    )
    .await;
    assert_eq!(copy["namespace"], "Languages::Spanish");

    // Deleting a namespace needs an explicit confirm.
    assert!(
        call(
            &app,
            t,
            "delete_namespace",
            json!({ "namespace": "Languages::Spanish", "confirm": false })
        )
        .await
        .is_err()
    );
    let gone = ok(
        &app,
        t,
        "delete_namespace",
        json!({ "namespace": "Languages::Spanish", "confirm": true }),
    )
    .await;
    assert_eq!(gone["deleted"], true);
    // Anna's copy is hers and stays.
    assert_eq!(
        ok(&app, &anna_token, "list_namespaces", json!({}))
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn an_agent_writes_docs_whose_questions_are_studied() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let t = token(&app, &a).await;
    let t = t.as_str();

    let body = "# Cells\n\nCells are the smallest unit of life. Each has a membrane.\n\n\
                > [!question] What is the smallest unit of life?\n> The cell.\n\n\
                > [!question] Why do cells divide?\n\nSee [[Membranes]].";
    let doc = ok(
        &app,
        t,
        "create_doc",
        json!({ "namespace": "Biology", "title": "Cells", "body": body, "tags": ["bio", "#basics"] }),
    )
    .await;
    let doc_id = doc["id"].as_i64().unwrap();
    assert_eq!(doc["namespace"], "Biology");
    assert_eq!(doc["tags"], json!(["basics", "bio"]));
    assert_eq!(doc["questions"].as_array().unwrap().len(), 1);
    assert_eq!(doc["open_questions"].as_array().unwrap().len(), 1);
    assert_eq!(doc["questions"][0]["memory"]["kind"], "new");

    let other = ok(
        &app,
        t,
        "create_doc",
        json!({ "namespace": "Biology", "title": "Membranes", "body": "Fat in two layers." }),
    )
    .await;
    let by_title =
        ok(&app, t, "get_doc", json!({ "title": "Membranes" })).await;
    assert_eq!(by_title["id"], other["id"]);
    assert_eq!(by_title["backlinks"][0]["title"], "Cells");
    let listed = ok(&app, t, "list_docs", json!({ "tag": "bio" })).await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["questions"], 1);
    assert_eq!(listed[0]["open_questions"], 1);

    // Appending a question adds it; the doc's text is the source.
    let appended = ok(
        &app,
        t,
        "update_doc",
        json!({ "doc_id": doc_id, "append": "> [!question] What holds a cell together?\n> Its membrane." }),
    )
    .await;
    assert_eq!(appended["questions"].as_array().unwrap().len(), 2);
    assert!(appended["body"].as_str().unwrap().ends_with("> Its membrane."));
    let q = appended["questions"][0]["question_id"].as_i64().unwrap();
    let got = ok(&app, t, "get_question", json!({ "question_id": q })).await;
    assert_eq!(got["doc"]["title"], "Cells");

    // Answering the open question writes its answer into the doc.
    let open = appended["open_questions"][0]["id"].as_i64().unwrap();
    let answered = ok(
        &app,
        t,
        "answer_open_question",
        json!({ "open_question_id": open, "answer": "To grow and to heal." }),
    )
    .await;
    assert_eq!(answered["front"], "Why do cells divide?");
    let doc_now = ok(&app, t, "get_doc", json!({ "doc_id": doc_id })).await;
    assert!(
        doc_now["body"].as_str().unwrap().contains("> To grow and to heal.")
    );
    assert_eq!(doc_now["open_questions"].as_array().unwrap().len(), 0);

    // A miss on a doc question comes with its passage, to repair. (Doc
    // questions skip the first look: their writer read the answer.)
    let missed = ok(
        &app,
        t,
        "answer_question",
        json!({ "question_id": q, "rating": "again" }),
    )
    .await;
    assert_eq!(missed["repair"]["doc_id"], doc_id);
    assert_eq!(missed["repair"]["heading"], "Cells");
    assert!(
        missed["repair"]["passage"]
            .as_str()
            .unwrap()
            .contains("smallest unit of life"),
        "{missed}"
    );

    // Moving and renaming; deleting needs a confirm.
    let moved = ok(
        &app,
        t,
        "update_doc",
        json!({ "doc_id": doc_id, "namespace": "Science::Biology", "title": "The cell", "tags": [] }),
    )
    .await;
    assert_eq!(
        (moved["namespace"].as_str(), moved["title"].as_str()),
        (Some("Science::Biology"), Some("The cell"))
    );
    assert_eq!(moved["tags"], json!([]));
    assert!(
        call(
            &app,
            t,
            "delete_doc",
            json!({ "doc_id": doc_id, "confirm": false })
        )
        .await
        .is_err()
    );
    let gone =
        ok(&app, t, "delete_doc", json!({ "doc_id": doc_id, "confirm": true }))
            .await;
    assert_eq!(gone["deleted"], true);
    let kept = ok(&app, t, "get_question", json!({ "question_id": q })).await;
    assert!(kept["doc"].is_null(), "its questions stay, without the doc");
}

#[tokio::test]
async fn open_questions_are_asked_answered_dropped_and_offered() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let t = token(&app, &a).await;
    let t = t.as_str();
    let made = ok(
        &app,
        t,
        "add_questions",
        json!({ "namespace": "Physics", "questions": [
            { "front": "Why is the sky blue?" },
            { "front": "Why do magnets attract?", "back": "  " },
        ] }),
    )
    .await;
    let open = ids(&made["open_question_ids"]);
    assert_eq!(open.len(), 2, "no answer, or only spaces, is an open question");

    let all = ok(&app, t, "list_open_questions", json!({})).await;
    assert_eq!(all.as_array().unwrap().len(), 2);
    assert_eq!(all[0]["namespace"], "Physics");
    assert_eq!(all[0]["readiness"]["kind"], "alone");
    assert_eq!(
        ok(&app, t, "list_open_questions", json!({ "ready_only": true })).await,
        json!([]),
        "a lone open question has nothing to hold on to yet"
    );

    let q = ok(
        &app,
        t,
        "answer_open_question",
        json!({ "open_question_id": open[0], "answer": "Air scatters blue light most." }),
    )
    .await;
    assert_eq!(q["state"], "new");
    assert_eq!(
        ok(
            &app,
            t,
            "drop_open_question",
            json!({ "open_question_id": open[1] })
        )
        .await["dropped"],
        true
    );
    assert_eq!(ok(&app, t, "list_open_questions", json!({})).await, json!([]));

    // When nothing is due, ready open questions are offered: one that
    // waited 30 days comes whether ready or not.
    let waiting = app
        .add_open_question(
            &a,
            app.decks(&a).await.unwrap()[0].id,
            "What is light?",
        )
        .await
        .unwrap();
    sqlx::query("UPDATE open_questions SET created_at = created_at - 40 * 86400 WHERE id = ?")
        .bind(waiting.id)
        .execute(&app.db)
        .await
        .unwrap();
    // The self-answered one skips the first look, so nothing is due yet.
    let next = ok(&app, t, "get_next_question", json!({})).await;
    assert_eq!(next["done"], true, "{next}");
    assert_eq!(
        next["open_questions_ready"][0]["front"], "What is light?",
        "{next}"
    );
}

#[tokio::test]
async fn tokens_only_do_what_they_were_given() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let mine = app.create_deck(&a, "Mine", "").await.unwrap();
    let other = app.create_deck(&a, "Private", "").await.unwrap();
    let card = app
        .create_card(&a, mine.id, NewCard::new("Hund", "dog"))
        .await
        .unwrap();
    let secret = app
        .create_card(&a, other.id, NewCard::new("secret", "diary"))
        .await
        .unwrap();

    // Read only: may look (even at the next question), may not write or
    // answer.
    let (_, ro) = app
        .create_token(a.user_id(), "reader", false, false, None)
        .await
        .unwrap();
    let ro = ro.as_str();
    let o = ok(&app, ro, "get_overview", json!({})).await;
    assert_eq!(
        (
            o["permissions"]["can_write"].clone(),
            o["permissions"]["can_review"].clone()
        ),
        (json!(false), json!(false))
    );
    ok(&app, ro, "list_questions", json!({})).await;
    for (tool, args) in [
        (
            "add_questions",
            json!({ "namespace": "Mine", "questions": [{ "front": "a", "back": "b" }] }),
        ),
        (
            "add_questions",
            json!({ "namespace": "New", "questions": [{ "front": "a", "back": "b" }] }),
        ),
        (
            "merge_namespaces",
            json!({ "namespaces": ["Mine", "Private"], "into": "x" }),
        ),
        ("update_question", json!({ "question_id": card.id, "back": "cat" })),
        ("delete_questions", json!({ "question_ids": [card.id] })),
        (
            "answer_question",
            json!({ "question_id": card.id, "rating": "good" }),
        ),
        ("import_csv", json!({ "namespace": "Mine", "csv": "a,b" })),
        ("create_doc", json!({ "namespace": "Mine", "title": "x" })),
        ("delete_namespace", json!({ "namespace": "Mine", "confirm": true })),
    ] {
        let r = call(&app, ro, tool, args).await;
        let r = match r {
            Ok(Value::Object(m)) if tool == "add_questions" => {
                Err(m["errors"].to_string()).and_then(|e: String| {
                    if e == "[]" { Ok(()) } else { Err(e) }
                })
            }
            Ok(_) => Ok(()),
            Err(e) => Err(e),
        };
        assert!(r.is_err(), "a read-only token could {tool}");
    }
    assert_eq!(app.card(&a, card.id).await.unwrap().back, "dog");

    // One namespace only: the other and its questions don't exist for it,
    // and it can't make new ones.
    let (_, narrow) = app
        .create_token(a.user_id(), "narrow", true, true, Some(vec![mine.id]))
        .await
        .unwrap();
    let narrow = narrow.as_str();
    let spaces = ok(&app, narrow, "list_namespaces", json!({})).await;
    assert_eq!(spaces.as_array().unwrap().len(), 1);
    assert_eq!(
        ok(&app, narrow, "get_overview", json!({})).await["permissions"]["all_namespaces"],
        false
    );
    assert!(
        call(&app, narrow, "get_question", json!({ "question_id": secret.id }))
            .await
            .is_err()
    );
    assert_eq!(
        ok(&app, narrow, "list_questions", json!({ "query": "secret" })).await
            ["total"],
        0
    );
    assert!(
        call(
            &app,
            narrow,
            "update_question",
            json!({ "question_id": card.id, "namespace": "Private" })
        )
        .await
        .is_err(),
        "can't move questions out"
    );
    let e = call(
        &app,
        narrow,
        "add_questions",
        json!({ "namespace": "Private", "questions": [{ "front": "a", "back": "b" }] }),
    )
    .await
    .unwrap_err();
    assert!(e.contains("Private"), "{e}");
    assert!(
        call(
            &app,
            narrow,
            "add_questions",
            json!({ "namespace": "Brand new", "questions": [{ "front": "a", "back": "b" }] }),
        )
        .await
        .is_err()
    );
    let next = ok(&app, narrow, "get_next_question", json!({})).await;
    assert_eq!(next["question"]["id"], card.id);

    // A revoked token stops working at once.
    let (tok, raw) =
        app.create_token(a.user_id(), "gone", true, true, None).await.unwrap();
    app.revoke_token(a.user_id(), tok.id).await.unwrap();
    let res = send(
        &app,
        Request::post("/mcp")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {raw}"))
            .body(Body::from("{}"))
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn an_agent_can_pause_and_resume_a_namespace() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let t = token(&app, &a).await;
    let t = t.as_str();
    ok(&app, t, "add_questions", json!({ "namespace": "Spanish", "questions": [{ "front": "hablar", "back": "to speak" }] }))
        .await;

    let paused = ok(
        &app,
        t,
        "update_namespace",
        json!({ "namespace": "Spanish", "status": "paused" }),
    )
    .await;
    assert_eq!(paused["status"], "paused");
    let next = ok(&app, t, "get_next_question", json!({})).await;
    assert!(
        next.get("question").is_none_or(Value::is_null),
        "a paused namespace is not studied: {next}"
    );
    let listed = ok(&app, t, "list_namespaces", json!({})).await;
    assert_eq!(listed[0]["status"], "paused");

    let back = ok(
        &app,
        t,
        "update_namespace",
        json!({ "namespace": "Spanish", "status": "active", "rename_to": "Languages::Spanish" }),
    )
    .await;
    assert_eq!(
        (back["status"].as_str(), back["namespace"].as_str()),
        (Some("active"), Some("Languages::Spanish"))
    );
    let next = ok(&app, t, "get_next_question", json!({})).await;
    assert_eq!(next["question"]["front"], "hablar");
    assert!(
        call(
            &app,
            t,
            "update_namespace",
            json!({ "namespace": "Languages::Spanish", "status": "asleep" })
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn empty_namespaces_are_not_listed() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    app.create_deck(&a, "Left empty", "").await.unwrap();
    let t = token(&app, &a).await;
    let t = t.as_str();
    assert_eq!(ok(&app, t, "list_namespaces", json!({})).await, json!([]));
    assert_eq!(
        ok(&app, t, "get_overview", json!({})).await["namespaces"],
        json!([])
    );
    // Writing into its path finds it again rather than making another.
    ok(&app, t, "add_questions", json!({ "namespace": "left empty", "questions": [{ "front": "a", "back": "b" }] }))
        .await;
    let listed = ok(&app, t, "list_namespaces", json!({})).await;
    assert_eq!(listed[0]["namespace"], "Left empty");
}

#[tokio::test]
async fn no_path_is_the_top_level() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let t = token(&app, &a).await;
    let t = t.as_str();
    let made = ok(&app, t, "add_questions", json!({ "namespace": " :: ", "questions": [{ "front": "a", "back": "b" }] }))
        .await;
    assert_eq!(made["namespace"], "");
    let again = ok(&app, t, "add_questions", json!({ "namespace": "", "questions": [{ "front": "c", "back": "d" }] }))
        .await;
    assert_eq!(again["added"], 1);
    let listed =
        ok(&app, t, "list_questions", json!({ "namespace": "" })).await;
    assert_eq!(listed["total"], 2, "both went into the one top level");
}

#[tokio::test]
async fn each_question_carries_its_own_settings() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let t = token(&app, &a).await;
    let t = t.as_str();

    // The account's plan is in the overview; agents read it, never set it.
    let overview = ok(&app, t, "get_overview", json!({})).await;
    assert_eq!(overview["plan"]["new_per_day"], 20);

    // Settings on writing: only what differs from the default is given.
    let made = ok(
        &app,
        t,
        "add_questions",
        json!({ "namespace": "Law", "questions": [
            { "front": "Article 1?", "back": "Dignity.", "aim": 0.95, "exam_date": "2099-06-30", "time_limit": 20, "typed_answers": true },
            { "front": "Article 2?", "back": "Freedom." },
        ] }),
    )
    .await;
    let ids = ids(&made["question_ids"]);
    let strict =
        ok(&app, t, "get_question", json!({ "question_id": ids[0] })).await;
    assert_eq!(
        strict["settings"],
        json!({ "aim": 0.95, "exam_date": "2099-06-30", "time_limit": 20, "typed_answers": true })
    );
    let plain =
        ok(&app, t, "get_question", json!({ "question_id": ids[1] })).await;
    assert_eq!(plain["settings"]["aim"], 0.9, "the default aim");
    assert!(plain["settings"]["exam_date"].is_null());

    // One question, then in bulk: by ids, a doc, a namespace.
    let one = ok(
        &app,
        t,
        "update_question",
        json!({ "question_id": ids[1], "aim": 0.8 }),
    )
    .await;
    assert_eq!(one["settings"]["aim"], 0.8);
    let doc = ok(
        &app,
        t,
        "create_doc",
        json!({ "namespace": "Law", "title": "Basic law", "body": "> [!question] Article 3?\n> Equality." }),
    )
    .await;
    let in_doc = doc["questions"][0]["question_id"].as_i64().unwrap();
    let r = ok(
        &app,
        t,
        "set_question_settings",
        json!({ "doc_id": doc["id"], "exam_date": "2099-07-01" }),
    )
    .await;
    assert_eq!(r["updated"], 1);
    let r = ok(
        &app,
        t,
        "set_question_settings",
        json!({ "namespace": "Law", "typed_answers": false, "time_limit": 0 }),
    )
    .await;
    assert_eq!(r["updated"], 3);
    let r = ok(
        &app,
        t,
        "set_question_settings",
        json!({ "question_ids": [ids[0]], "exam_date": "" }),
    )
    .await;
    assert_eq!(r["updated"], 1);
    let strict =
        ok(&app, t, "get_question", json!({ "question_id": ids[0] })).await;
    assert_eq!(
        strict["settings"],
        json!({ "aim": 0.95, "exam_date": null, "time_limit": 0, "typed_answers": false }),
        "an empty exam date clears it; what isn't given stays"
    );
    let three =
        ok(&app, t, "get_question", json!({ "question_id": in_doc })).await;
    assert_eq!(three["settings"]["exam_date"], "2099-07-01");

    // Bad values and unclear targets are refused.
    for args in [
        json!({ "namespace": "Law", "aim": 1.5 }),
        json!({ "namespace": "Law", "exam_date": "soon" }),
        json!({ "aim": 0.9 }),
        json!({ "namespace": "Law", "doc_id": doc["id"], "aim": 0.9 }),
        json!({ "namespace": "Law" }),
    ] {
        assert!(
            call(&app, t, "set_question_settings", args.clone()).await.is_err(),
            "{args}"
        );
    }
}
