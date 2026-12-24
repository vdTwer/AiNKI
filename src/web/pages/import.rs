//! Importing Anki packages and CSV files.

#[allow(
    clippy::wildcard_imports,
    reason = "a page sees the shared web plumbing and its sibling pages, as when they were one file"
)]
use crate::web::*;

pub(crate) async fn import_page(
    State(app): State<AppState>,
    user: WebUser,
    Flash(msg): Flash,
) -> WebResult {
    let access = user.access();
    let decks = open_decks(app.namespaces(&access).await?, None);
    let last = app.last_used_deck(&access).await?;
    let namespace = decks
        .iter()
        .find(|d| Some(d.id) == last)
        .or_else(|| decks.first())
        .map_or("", |d| d.name.as_str());
    Ok(layout_in(
        Nav::Add,
        "Import",
        Some(&user.0),
        html! {
            (add_head("import", "Import", flash(msg.as_deref())))
            p.muted.lede { "From Anki (.apkg) or a CSV file. Your review history comes along." }
            section.set {
                div.set-about { h2 { "From Anki" } p { "In Anki: File → Export…, Anki Deck Package, with scheduling information." } }
                div.set-rows {
                    // Picking or dropping a file sends it (app.js).
                    form.import-drop method="post" action="/import" enctype="multipart/form-data" data-autosubmit {
                        input type="hidden" name="kind" value="apkg";
                        label.file.drop title="Each question keeps the first two fields of its note, the first image of each side and its review history; cloze notes become one question per gap." {
                            svg width="28" height="28" viewBox="0 0 28 28" aria-hidden="true" { path d="M14 4 V18 M8 12 L14 18 L20 12 M5 23 H23" fill="none" stroke="currentColor" stroke-width="1.5" {} }
                            span.drop-text { "Drop an Anki file here, or " span.go { "choose one" } }
                            span.kinds { ".apkg · .colpkg · up to " (crate::import::MAX_IMPORT_BYTES / 1024 / 1024) " MB" }
                            input type="file" name="file" accept=".apkg,.colpkg" required;
                        }
                        noscript { div.form-foot { button.btn.primary type="submit" { "Import Anki deck" } } }
                    }
                }
            }
            section.set {
                div.set-about { h2 { "From a CSV file" } p { "One question per line: the question, then the answer. Commas, semicolons or tabs work. A header line \"front,back\" is skipped." } }
                div.set-rows {
                    form method="post" action="/import" enctype="multipart/form-data" {
                            input type="hidden" name="kind" value="csv";
                            label.set-row { span { "Into namespace" }
                                (namespace_field(&decks, namespace, None))
                            }
                            label.set-field.paste { "Paste the questions"
                                textarea.csv id="csv-text" name="text" rows="5" placeholder="Hund,dog\nKatze,cat" {}
                            }
                            label.file.attach {
                                span.attach-text { "Or choose a file" }
                                " " span.muted.optional { "(.csv, .tsv, .txt)" }
                                input type="file" name="file" accept=".csv,.tsv,.txt";
                            }
                            div.form-foot { button.btn type="submit" { "Import CSV" } }
                        }
                }
            }
        },
    )
    .into_response())
}

pub(crate) async fn import_upload(
    State(app): State<AppState>,
    user: WebUser,
    mp: Multipart,
) -> WebResult {
    let access = user.access();
    let mut fields = match read_multipart(mp).await {
        Ok(f) => f,
        Err(e) => return or_back("/import", Err(e)),
    };
    let file = fields.remove("file");
    let text = |k: &str| field_text(&fields, k);
    // The file has to be picked again anyway, so problems come back as a
    // message on the import page.
    let report = async {
        Ok::<_, AppError>(match text("kind").as_str() {
            "apkg" => {
                let data = file
                    .filter(|d| !d.is_empty())
                    .ok_or_else(|| AppError::bad("choose a file"))?;
                app.import_apkg(&access, data).await?
            }
            "csv" => {
                let mut body = String::from_utf8_lossy(
                    file.as_deref().unwrap_or_default(),
                )
                .to_string();
                if body.trim().is_empty() {
                    body = text("text");
                }
                if body.trim().is_empty() {
                    return Err(AppError::bad(
                        "paste the questions or choose a file",
                    ));
                }
                let (ns, _) =
                    app.namespace(&access, &text("namespace")).await?;
                app.import_csv(&access, ns.id, &body).await?
            }
            _ => return Err(AppError::bad("unknown import type")),
        })
    }
    .await;
    let report = match report {
        Ok(r) => r,
        Err(e) => return or_back("/import", Err(e)),
    };
    let mut msg =
        format!("Imported {}", count(report.cards_imported, "question"));
    if report.reviews_imported > 0 {
        msg += &format!(", {}", count(report.reviews_imported, "review"));
    }
    if report.images_imported > 0 {
        msg += &format!(", {}", count(report.images_imported, "image"));
    }
    if !report.decks_created.is_empty() {
        let names: Vec<String> =
            report.decks_created.iter().map(|n| deck_plain(n)).collect();
        msg += &format!(". New namespaces: {}", names.join(", "));
    }
    if report.skipped > 0 {
        msg += &format!(". Skipped {} empty", report.skipped);
    }
    msg.push('.');
    Ok(redirect_msg("/", &msg))
}
