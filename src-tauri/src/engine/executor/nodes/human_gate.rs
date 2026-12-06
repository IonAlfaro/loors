use super::*;

pub(in crate::engine::executor) async fn run_human_gate_node(
    run_id: &str,
    node: &GraphNode,
    gate_slot: &GateSlot,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    emit: &EventEmitter,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let prompt_msg = ctx.render_template(&config_str(
        node,
        "message",
        "Review the changes and decide whether to approve or request another iteration.",
    ));
    let preview_tpl = config_str(node, "previewTemplate", "");
    let timeout_mins = config_u64(node, "timeoutMinutes", 0);
    let iter = ctx.iteration;
    let preview_content = if !preview_tpl.trim().is_empty() {
        ctx.render_template(&preview_tpl)
    } else {
        let diff = capture_git_diff(&ctx.workspace).await;
        ctx.last_git_diff = diff.clone();
        if diff.trim().is_empty() && !ctx.last_agent_output.trim().is_empty() {
            ctx.last_agent_output.clone()
        } else {
            diff
        }
    };

    let form_schema =
        match crate::engine::gate_form::parse_schema(&config_str(node, "formSchema", "")) {
            Ok(schema) => schema,
            Err(err) => {
                return NodeStepOutcome::Finish(
                    RunOutcomeKind::Failed,
                    format!("Human Gate: {err}"),
                )
            }
        };
    let form_initial = form_schema.as_ref().and_then(|_| {
        crate::engine::gate_form::parse_initial(&ctx.render_template(&config_str(
            node,
            "formDefaults",
            "",
        )))
    });
    let four_eyes = node
        .data
        .config
        .get("fourEyes")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let sla = match crate::engine::gate_sla::GateSla::from_config(
        |key| node.data.config.get(key).and_then(Value::as_f64),
        |key| expand_env_vars(&config_str(node, key, "")),
    ) {
        Ok(sla) => sla,
        Err(err) => {
            return NodeStepOutcome::Finish(RunOutcomeKind::Failed, format!("Human Gate: {err}"))
        }
    };

    let telegram_cfg = crate::engine::gate_channels::TelegramGateConfig::from_values(
        &expand_env_vars(&config_str(node, "telegramBotToken", "")),
        &expand_env_vars(&config_str(node, "telegramChatId", "")),
        node.data
            .config
            .get("includeDiffInMessage")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    );
    let email_cfg = gate_email_config(node);
    let sla_mail = email_cfg.clone();
    // Chat and email replies carry no form data, so a gate with a form is answered in the panel.
    let (telegram_cfg, email_cfg) =
        if form_schema.is_some() && (telegram_cfg.is_some() || email_cfg.is_some()) {
            log(
            iter,
            LogStreamKind::System,
            "Human Gate with a form: it is answered in the panel; Telegram and email are not used."
                .to_string(),
        );
            (None, None)
        } else {
            (telegram_cfg, email_cfg)
        };
    let mut external_channels: Vec<String> = Vec::new();
    if telegram_cfg.is_some() {
        external_channels.push("telegram".to_string());
    }
    if email_cfg.is_some() {
        external_channels.push("email".to_string());
    }
    // The gate is stored before anybody is told about it. After a restart the same node of
    // the same run finds its gate again: same request id, same absolute deadline, and the
    // decision if one was made while the process was down.
    let now_ms = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    };
    let fresh_request_id = crate::headless::generate_random_token();
    let stored_gate = crate::runstore::gate_open(&crate::runstore::NewGate {
        request_id: fresh_request_id.clone(),
        run_id: run_id.to_string(),
        node_id: node.id.clone(),
        node_title: node.data.title.clone(),
        iteration: iter,
        message: prompt_msg.clone(),
        preview: preview_content.clone(),
        channels: external_channels.clone(),
        timeout_ms: (timeout_mins > 0).then(|| timeout_mins.saturating_mul(60_000)),
        form_schema: form_schema.clone(),
        form_initial: form_initial.clone(),
        four_eyes,
        // With a working calendar the expiry is counted in working time too.
        deadline_ms: sla
            .calendar
            .as_ref()
            .filter(|_| timeout_mins > 0)
            .map(|c| c.add_working_seconds(now_ms(), timeout_mins.saturating_mul(60))),
    })
    .and_then(|res| match res {
        Ok(gate) => Some(gate),
        Err(err) => {
            eprintln!("Human Gate could not be stored durably: {err}");
            None
        }
    });
    let request_id = stored_gate
        .as_ref()
        .map(|g| g.request_id.clone())
        .unwrap_or(fresh_request_id);
    let deadline_ms: Option<u64> = match &stored_gate {
        Some(gate) => gate.deadline_ms,
        None => {
            (timeout_mins > 0).then(|| now_ms().saturating_add(timeout_mins.saturating_mul(60_000)))
        }
    };
    // Waiting itself uses the runtime clock; only the stored deadline is wall-clock time.
    // Approval links need this server's public address and a signing secret, and a gate
    // without a form (a form can only be filled in in the panel).
    let link_base = {
        let configured = expand_env_vars(&config_str(node, "approvalLinkBaseUrl", ""));
        if configured.trim().is_empty() {
            std::env::var("LOORS_PUBLIC_URL").unwrap_or_default()
        } else {
            configured
        }
    };
    let link_plan = (form_schema.is_none()
        && !link_base.trim().is_empty()
        && crate::engine::approval_links::secret().is_some())
    .then(|| crate::engine::gate_channels::LinkPlan {
        base_url: link_base.trim().to_string(),
        expires_ms: deadline_ms.unwrap_or_else(|| now_ms().saturating_add(24 * 3_600_000)),
    });
    let wait_deadline = deadline_ms.map(|d| {
        tokio::time::Instant::now() + std::time::Duration::from_millis(d.saturating_sub(now_ms()))
    });
    let predecided: Option<HumanDecision> = stored_gate
        .as_ref()
        .filter(|g| g.status == "decided")
        .and_then(|g| {
            Some(HumanDecision {
                request_id: g.request_id.clone(),
                approved: g.approved?,
                feedback: g.feedback.clone(),
                channel: g.channel.clone(),
                decided_by: g.decided_by.clone(),
                data: g.form_data.clone(),
            })
        });
    let (tx, mut rx) = oneshot::channel::<HumanDecision>();
    if predecided.is_none() {
        if let Ok(mut slot) = gate_slot.lock() {
            if slot.is_some() {
                return NodeStepOutcome::Finish(
                    RunOutcomeKind::Failed,
                    "Another Human Gate is already pending".into(),
                );
            }
            *slot = Some((request_id.clone(), tx));
        }
    }

    emit(EngineEvent::NodeStatus {
        run_id: run_id.to_string(),
        node_id: node.id.clone(),
        status: NodeStatusKind::Paused,
        iteration: iter,
        message: Some(prompt_msg.clone()),
    });
    // Variables for the nodes that follow ({{gate_code}}, {{gate_decided_by}}...): a
    // database node can log what was sent, to whom, with which code and the outcome.
    ctx.last_gate_code = crate::engine::gate_channels::short_code(&request_id);
    ctx.last_gate_request_id = request_id.clone();
    ctx.last_gate_sent_at = crate::engine::gate_audit::iso_utc(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    );
    ctx.last_gate_recipients = {
        let mut r: Vec<String> = Vec::new();
        if let Some(c) = &email_cfg {
            r.extend(c.to.iter().cloned());
        }
        if let Some(c) = &telegram_cfg {
            r.extend(c.chat_ids.iter().map(|id| format!("telegram:{id}")));
        }
        r.join(", ")
    };
    ctx.last_gate_outcome = "pending".to_string();
    ctx.last_gate_channel.clear();
    ctx.last_gate_decided_by.clear();
    ctx.last_gate_feedback.clear();
    ctx.last_gate_data.clear();
    ctx.last_gate_diff.clear();
    if predecided.is_none() {
        emit(EngineEvent::HumanGateWaiting {
            request_id: request_id.clone(),
            run_id: run_id.to_string(),
            node_id: node.id.clone(),
            node_title: node.data.title.clone(),
            iteration: iter,
            message: prompt_msg.clone(),
            git_diff: preview_content.clone(),
            external_channels,
            form_schema: stored_gate
                .as_ref()
                .and_then(|g| g.form_schema.clone())
                .or_else(|| form_schema.clone()),
            form_initial: stored_gate
                .as_ref()
                .and_then(|g| g.form_initial.clone())
                .or_else(|| form_initial.clone()),
            four_eyes,
        });
    }
    log(
        iter,
        LogStreamKind::System,
        format!("Human Gate paused: {prompt_msg}"),
    );
    if let Some(cfg) = email_cfg.filter(|_| predecided.is_none()) {
        match crate::engine::gate_channels::notify_email(
                    &cfg,
                    gate_slot.clone(),
                    &request_id,
                    &node.data.title,
                    iter,
                    &prompt_msg,
                    &preview_content,
                    link_plan.as_ref(),
                )
                .await
                {
                    Ok(code) => log(
                        iter,
                        LogStreamKind::System,
                        format!("Email sent to {}. Waiting for the reply «approve {code}» or «reject {code}».", cfg.to.join(", ")),
                    ),
                    Err(e) => log(
                        iter,
                        LogStreamKind::Stderr,
                        format!("Could not notify by email: {e}. The gate keeps waiting for another reply or for expiry."),
                    ),
                }
    }
    if let Some(cfg) = telegram_cfg.filter(|_| predecided.is_none()) {
        match crate::engine::gate_channels::notify_telegram(
                    &cfg,
                    gate_slot.clone(),
                    &request_id,
                    &node.data.title,
                    iter,
                    &prompt_msg,
                    &preview_content,
                )
                .await
                {
                    Ok(code) => log(
                        iter,
                        LogStreamKind::System,
                        format!("Notice sent to Telegram. Waiting for the reply «approve {code}» or «reject {code}»."),
                    ),
                    Err(e) => log(
                        iter,
                        LogStreamKind::Stderr,
                        format!("Could not notify by Telegram: {e}. The gate keeps waiting for another reply or for expiry."),
                    ),
                }
    }

    let response = if let Some(decision) = predecided.clone() {
        Ok(Ok(decision))
    } else {
        let mut ticks: u32 = 0;
        // Service levels are measured from when the gate was first opened, so a restart
        // neither repeats a notice that went out nor forgets one that is overdue.
        let created_ms = stored_gate
            .as_ref()
            .map(|g| g.created_ms)
            .unwrap_or_else(now_ms);
        let (remind_at, escalate_at) = (sla.remind_at(created_ms), sla.escalate_at(created_ms));
        let mut reminded = stored_gate
            .as_ref()
            .is_some_and(|g| g.reminded_ms.is_some());
        let mut escalated = stored_gate
            .as_ref()
            .is_some_and(|g| g.escalated_ms.is_some());
        loop {
            tokio::select! {
                res = &mut rx => break Ok(res),
                _ = tokio::time::sleep(std::time::Duration::from_millis(250)) => {
                    if cancel.load(Ordering::SeqCst) {
                        break Err("cancelled");
                    }
                    if wait_deadline.is_some_and(|d| tokio::time::Instant::now() >= d) {
                        break Err("expired");
                    }
                    if let Some(stage) = crate::engine::gate_sla::due_stage(now_ms(), remind_at, escalate_at, reminded, escalated) {
                        match stage {
                            crate::engine::gate_sla::SlaStage::Reminder => reminded = true,
                            crate::engine::gate_sla::SlaStage::Escalated => { reminded = true; escalated = true; }
                        }
                        // Only the process that records the stage sends the notice.
                        if crate::runstore::gate_sla_mark(&request_id, stage.name()) {
                            let is_escalation = stage == crate::engine::gate_sla::SlaStage::Escalated;
                            emit(EngineEvent::HumanGateSla {
                                request_id: request_id.clone(),
                                run_id: run_id.to_string(),
                                node_id: node.id.clone(),
                                node_title: node.data.title.clone(),
                                stage: stage.name().to_string(),
                                message: prompt_msg.clone(),
                            });
                            log(iter, LogStreamKind::System, format!(
                                "Human Gate {}: has been waiting {} min for a decision.",
                                if is_escalation { "ESCALADO" } else { "recordatorio" },
                                now_ms().saturating_sub(created_ms) / 60_000,
                            ));
                            crate::engine::gate_audit::record(&crate::engine::gate_audit::GateAuditEntry {
                                run_id,
                                node_id: &node.id,
                                node_title: &node.data.title,
                                iteration: iter,
                                request_id: &request_id,
                                outcome: stage.name(),
                                channel: None,
                                decided_by: None,
                                feedback: None,
                                message: &prompt_msg,
                                preview: &preview_content,
                                data: None,
                                diff: None,
                            });
                            if let Some(cfg) = &sla_mail {
                                let to = if is_escalation && !sla.escalate_to.is_empty() { sla.escalate_to.clone() } else { cfg.to.clone() };
                                if let Err(err) = crate::engine::gate_channels::notify_sla_email(
                                    cfg, to, &request_id, &node.data.title, is_escalation, &prompt_msg,
                                    now_ms().saturating_sub(created_ms) / 60_000, link_plan.as_ref(),
                                ).await {
                                    log(iter, LogStreamKind::Stderr, format!("Could not send the SLA notice by email: {err}"));
                                }
                            }
                        }
                    }
                    // An answer can also arrive through the history (another process, or the
                    // API while this run was not the one holding the gate).
                    ticks = ticks.wrapping_add(1);
                    if ticks.is_multiple_of(8) {
                        if let Some(Ok(Some(gate))) = crate::runstore::with_current(|store| store.get_gate(&request_id)) {
                            if let (true, Some(approved)) = (gate.status == "decided", gate.approved) {
                                break Ok(Ok(HumanDecision {
                                    request_id: gate.request_id.clone(),
                                    approved,
                                    feedback: gate.feedback.clone(),
                                    channel: gate.channel.clone(),
                                    decided_by: gate.decided_by.clone(),
                                    data: gate.form_data.clone(),
                                }));
                            }
                        }
                    }
                }
            }
        }
    };
    if let Ok(mut slot) = gate_slot.lock() {
        if slot.as_ref().map(|(id, _)| id.as_str()) == Some(request_id.as_str()) {
            slot.take();
        }
    }
    if predecided.is_none() {
        emit(EngineEvent::HumanGateResolved {
            request_id: request_id.clone(),
            run_id: run_id.to_string(),
        });
    }
    // What the reviewer submitted and how it differs from the pre-filled values (approvals only).
    let (gate_data_text, gate_diff_text) = match &response {
        Ok(Ok(d)) if d.approved && d.data.is_some() => {
            let data = d.data.clone().unwrap_or(Value::Null);
            let initial = stored_gate
                .as_ref()
                .and_then(|g| g.form_initial.clone())
                .or_else(|| form_initial.clone());
            (
                Some(data.to_string()),
                Some(crate::engine::gate_form::diff(initial.as_ref(), &data).to_string()),
            )
        }
        _ => (None, None),
    };
    let audit = |outcome: &str, d: Option<&HumanDecision>| {
        crate::engine::gate_audit::record(&crate::engine::gate_audit::GateAuditEntry {
            run_id,
            node_id: &node.id,
            node_title: &node.data.title,
            iteration: iter,
            request_id: &request_id,
            outcome,
            channel: d.and_then(|d| d.channel.as_deref()),
            decided_by: d.and_then(|d| d.decided_by.as_deref()),
            feedback: d.and_then(|d| d.feedback.as_deref()),
            message: &prompt_msg,
            preview: &preview_content,
            data: gate_data_text.as_deref(),
            diff: gate_diff_text.as_deref(),
        });
    };
    ctx.last_gate_outcome = match &response {
        Err("expired") => "expired".to_string(),
        Err(_) | Ok(Err(_)) => "cancelled".to_string(),
        Ok(Ok(d)) if d.approved => "approved".to_string(),
        Ok(Ok(_)) => "rejected".to_string(),
    };
    if let Ok(Ok(d)) = &response {
        crate::runstore::gate_decide(
            &request_id,
            d.approved,
            d.feedback.as_deref(),
            d.channel.as_deref(),
            d.decided_by.as_deref(),
            d.data.as_ref(),
        );
    }
    crate::runstore::gate_close(&request_id, &ctx.last_gate_outcome);
    if let Ok(Ok(d)) = &response {
        ctx.last_gate_channel = d.channel.clone().unwrap_or_default();
        ctx.last_gate_decided_by = d.decided_by.clone().unwrap_or_default();
        ctx.last_gate_feedback = d.feedback.clone().unwrap_or_default();
        ctx.last_gate_data = gate_data_text.clone().unwrap_or_default();
        ctx.last_gate_diff = gate_diff_text.clone().unwrap_or_default();
    }
    match response {
        Err("expired") => {
            audit("expired", None);
            NodeStepOutcome::Finish(
                RunOutcomeKind::Cancelled,
                "Human Gate approval expired".into(),
            )
        }
        Err(_) => {
            audit("cancelled", None);
            NodeStepOutcome::Finish(RunOutcomeKind::Cancelled, "Human Gate cancelled.".into())
        }
        Ok(Ok(decision)) => {
            let who = decision
                .decided_by
                .clone()
                .unwrap_or_else(|| "desconocido".to_string());
            audit(
                if decision.approved {
                    "approved"
                } else {
                    "rejected"
                },
                Some(&decision),
            );
            if decision.approved {
                log(
                    iter,
                    LogStreamKind::System,
                    format!("Human Gate: APPROVED by {who}."),
                );
                NodeStepOutcome::Continue("approved".to_string())
            } else {
                let fb = decision.feedback.unwrap_or_else(|| {
                    "The user requested adjustments to the changes.".to_string()
                });
                ctx.current_prompt = format!(
                    "Human feedback (iteration {iter}):\n{fb}\n\nOriginal goal:\n{}",
                    ctx.initial_prompt
                );
                log(
                    iter,
                    LogStreamKind::System,
                    format!(
                        "Human Gate: REJECTED by {who} with feedback -> {}",
                        truncate(&fb, 180)
                    ),
                );
                NodeStepOutcome::Continue("rejected".to_string())
            }
        }
        Ok(Err(_)) => NodeStepOutcome::Finish(
            RunOutcomeKind::Cancelled,
            "Human Gate cancelled.".to_string(),
        ),
    }
}
