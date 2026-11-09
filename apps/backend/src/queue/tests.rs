use super::*;

fn item(title: &str) -> ReviewItem {
    ReviewItem {
        id: Uuid::new_v4().to_string(),
        title: title.to_string(),
        prompt: format!("Decide on {title}"),
        options: vec!["Approve".to_string()],
        state: ItemState::Open,
        comments: Vec::new(),
        expanded_detail: None,
        target_files: vec!["a/.connor.jsonc".to_string()],
    }
}

fn queue() -> ReviewQueue {
    ReviewQueue::restored(
        vec![item("1. First"), item("2. Second"), item("3. Third")],
        0,
    )
}

fn id(q: &ReviewQueue, n: usize) -> String {
    q.items()[n].id.clone()
}

fn answer(q: &mut ReviewQueue, n: usize, text: &str) {
    let item_id = id(q, n);
    q.stage(StageInput {
        item_id,
        answer: Some(text.to_string()),
        comment: None,
    })
    .unwrap();
}

fn note(q: &mut ReviewQueue, n: usize, text: &str) {
    let item_id = id(q, n);
    q.stage(StageInput {
        item_id,
        answer: None,
        comment: Some(text.to_string()),
    })
    .unwrap();
}

fn drafted(text: &str, revised: bool) -> ItemState {
    ItemState::Drafted {
        answer: Answer::new(text).unwrap(),
        revised,
    }
}

fn locked(text: &str) -> ItemState {
    ItemState::Locked {
        answer: Answer::new(text).unwrap(),
    }
}

#[test]
fn an_answer_is_trimmed_and_never_empty() {
    assert_eq!(Answer::new("  yes ").unwrap().as_str(), "yes");
    assert!(Answer::new("  ").is_none());
    let json = r#"{"kind":"locked","answer":""}"#;
    assert!(serde_json::from_str::<ItemState>(json).is_err());
}

#[test]
fn staging_moves_an_item_through_its_states() {
    let mut q = queue();
    answer(&mut q, 0, " yes ");
    assert_eq!(q.items()[0].state, drafted("yes", false));
    answer(&mut q, 0, "no");
    assert_eq!(q.items()[0].state, drafted("no", true));
    answer(&mut q, 0, "   ");
    assert_eq!(q.items()[0].state, ItemState::Open);

    answer(&mut q, 0, "yes");
    note(&mut q, 0, "  ");
    assert_eq!(
        q.items()[0].state,
        drafted("yes", false),
        "a blank note changes nothing"
    );
    note(&mut q, 0, " why? ");
    assert_eq!(q.items()[0].comments, ["why?"]);
    assert_eq!(q.items()[0].state, drafted("yes", true));

    let missing = q.stage(StageInput {
        item_id: "missing".to_string(),
        answer: Some("x".to_string()),
        comment: None,
    });
    assert!(matches!(missing, Err(QueueError::NoItem { .. })));
}

#[test]
fn a_locked_item_refuses_edits_until_it_is_reopened() {
    let mut q = queue();
    answer(&mut q, 0, "strict");
    q.lock_answered();
    assert_eq!(q.items()[0].state, locked("strict"));
    assert_eq!(q.items()[1].state, ItemState::Open, "open items stay open");

    let item_id = id(&q, 0);
    let edited = q.stage(StageInput {
        item_id: item_id.clone(),
        answer: Some("other".to_string()),
        comment: None,
    });
    assert!(matches!(edited, Err(QueueError::ItemLocked { .. })));
    let noted = q.stage(StageInput {
        item_id: item_id.clone(),
        answer: None,
        comment: Some("late".to_string()),
    });
    assert!(matches!(noted, Err(QueueError::ItemLocked { .. })));
    assert_eq!(q.items()[0].state, locked("strict"), "nothing changed");
    assert!(q.split_in_place(&item_id, None).is_err());
    assert!(
        q.replace_with_subitems(&item_id, vec![item("x")]).is_err(),
        "a locked item is not split"
    );

    q.reopen(&item_id).unwrap();
    assert_eq!(q.items()[0].state, drafted("strict", true));
    answer(&mut q, 0, "other");
    assert_eq!(q.items()[0].state, drafted("other", true));
    assert!(matches!(
        q.reopen("missing"),
        Err(QueueError::NoItem { .. })
    ));
}

#[test]
fn splitting_in_place_adds_part_b() {
    let mut q = queue();
    let item_id = id(&q, 1);
    assert!(q.split_in_place(&item_id, Some("  ")).unwrap());
    assert_eq!(q.items().len(), 4);
    assert_eq!(q.active(), 1);
    assert_eq!(q.items()[1].title, "2. Second (Part A: Core)");
    assert!(
        q.items()[1]
            .expanded_detail
            .as_deref()
            .unwrap()
            .ends_with("before locking.")
    );
    assert_eq!(q.items()[2].title, "2. Second (Part B: Follow-up)");
    assert_eq!(q.items()[2].target_files, ["a/.connor.jsonc"]);
    assert!(!q.split_in_place("missing", None).unwrap());
}

#[test]
fn sub_items_replace_one_item_or_nothing() {
    let mut q = queue();
    let item_id = id(&q, 2);
    assert!(!q.replace_with_subitems(&item_id, Vec::new()).unwrap());
    assert!(!q.replace_with_subitems("missing", vec![item("x")]).unwrap());
    assert!(
        q.replace_with_subitems(&item_id, vec![item("x"), item("y")])
            .unwrap()
    );
    let titles: Vec<&str> = q.items().iter().map(|i| i.title.as_str()).collect();
    assert_eq!(titles, ["1. First", "2. Second", "x", "y"]);
    assert_eq!(q.active(), 2);
}

#[test]
fn the_active_index_stays_inside_the_queue() {
    let mut q = queue();
    assert!(q.select(2));
    assert!(!q.select(3), "no item 3");
    assert_eq!(q.active(), 2);
    let restored = ReviewQueue::restored(vec![item("only")], 9);
    assert_eq!(restored.active(), 0);
    assert_eq!(ReviewQueue::default().active(), 0);

    let added = q.add_items(ProposedItems {
        reply: "two".to_string(),
        items: vec![item("a"), item("b")],
    });
    assert_eq!(added, 2);
    assert_eq!(q.active(), 3, "the first new item is selected");
    assert_eq!(q.last_reply(), Some("two"));
}

#[test]
fn locking_keeps_a_submitted_answer_and_marks_only_drafts() {
    let mut q = queue();
    answer(&mut q, 0, "a");
    answer(&mut q, 2, "c");
    assert_eq!(q.answered().count(), 2);
    q.lock_answered();
    let states: Vec<&str> = q.items().iter().map(|i| i.state.label()).collect();
    assert_eq!(states, ["locked", "unanswered", "locked"]);
}

#[test]
fn the_queue_file_round_trips_and_a_bad_answer_is_corrupt() {
    let root = std::env::temp_dir().join(format!("connor-queue-store-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let store = QueueStore::new(&root);
    assert_eq!(store.load("t1").unwrap(), ReviewQueue::default());
    store
        .update::<_, QueueStoreError>("t1", |q| {
            q.add_items(ProposedItems {
                reply: String::new(),
                items: vec![item("a")],
            });
            Ok(())
        })
        .unwrap();
    let loaded = store.load("t1").unwrap();
    assert_eq!(loaded.items().len(), 1);
    assert_eq!(loaded.last_reply(), None);
    assert_eq!(
        store.counts(),
        [QueueCount {
            thread_id: "t1".to_string(),
            items: 1
        }]
    );

    let failed: Result<(), QueueStoreError> = store.update("t1", |q| {
        q.add_items(ProposedItems::default());
        Err(QueueStoreError::Corrupt {
            path: "x".to_string(),
            reason: "no".to_string(),
        })
    });
    assert!(failed.is_err());
    assert_eq!(
        store.load("t1").unwrap().items().len(),
        1,
        "a failed change saves nothing"
    );

    store.insert_new("t1", &ReviewQueue::default()).unwrap();
    assert_eq!(
        store.load("t1").unwrap().items().len(),
        1,
        "insert_new keeps it"
    );

    std::fs::write(
        root.join(".connor-state/queues/t2.json"),
        r#"{"items":[{"id":"i","title":"t","prompt":"p","options":[],"state":{"kind":"locked","answer":"  "}}]}"#,
    )
    .unwrap();
    assert!(matches!(
        store.load("t2"),
        Err(QueueStoreError::Corrupt { .. })
    ));
    let _ = std::fs::remove_dir_all(&root);
}
