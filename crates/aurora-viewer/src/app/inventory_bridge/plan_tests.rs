use super::*;
use crate::world::inventory::Folder;
use aurora_net::inventory::InvFolder;

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

/// Root 1 > Mixed 10 (items 100 and up), Clothes 11 (type 5), Trash 12.
fn inventory(items: u128) -> Inventory {
    let mut inv = Inventory {
        root: id(1),
        owner: id(2),
        background_idle: true,
        ..Default::default()
    };
    for (folder, parent, kind, name) in [
        (id(1), Uuid::nil(), 8, "My inventory"),
        (id(10), id(1), -1, "Mixed"),
        (id(11), id(1), 5, "Clothes"),
        (id(12), id(1), 14, "Trash"),
    ] {
        inv.folders.insert(
            folder,
            Folder {
                info: InvFolder {
                    id: folder,
                    parent,
                    name: name.into(),
                    type_default: kind,
                    ..Default::default()
                },
                children: if parent.is_nil() { vec![id(10), id(11), id(12)] } else { vec![] },
                items: if folder == id(10) {
                    (100..100 + items).map(id).collect()
                } else {
                    vec![]
                },
                state: FetchState::Fetched,
                library: false,
            },
        );
    }
    for n in 100..100 + items {
        inv.items.insert(id(n), item(n));
    }
    inv
}

fn item(n: u128) -> InvItem {
    InvItem {
        id: id(n),
        parent: id(10),
        owner: id(2),
        base_mask: actions::COPY,
        owner_mask: actions::COPY,
        ..Default::default()
    }
}

fn parent(inv: &Inventory, n: u128) -> Uuid {
    actions::parent(inv, id(n)).expect("item")
}

fn plan(folders: &[(u128, u128, &str)], moves: &[(u128, u128)]) -> Request {
    Request {
        version: 1,
        request_id: id(900),
        bridge_session: id(901),
        folders: folders
            .iter()
            .map(|(folder, parent, name)| NewFolder {
                id: id(*folder),
                parent_id: id(*parent),
                name: (*name).into(),
            })
            .collect(),
        moves: moves
            .iter()
            .map(|(item, to)| Move {
                item_id: id(*item),
                source_id: id(10),
                destination_id: id(*to),
            })
            .collect(),
    }
}

fn job(inv: &Inventory, request: Request) -> Job {
    Review::new(inv, request, &HashSet::new()).expect("valid plan").start()
}

/// Runs a job against the demo's server; returns the number of changes sent.
fn run(inv: &mut Inventory, job: &mut Job) -> usize {
    let none = HashSet::new();
    let mut changes = 0;
    while let Some(change) = job.next_change(inv, &none, &none) {
        changes += 1;
        job.submitted(id(5000));
        assert!(job.owns(id(5000)));
        let reply = actions::demo_mutate(inv, id(2), change).expect("demo server");
        job.finish(Some(&reply.created));
    }
    changes
}

#[test]
fn inventory_plan_makes_nested_folders_and_moves_the_items() {
    let mut inv = inventory(3);
    let folders = [(50, 1, "Building"), (51, 50, "Textures"), (52, 1, "Unused")];
    let mut job = job(&inv, plan(&folders, &[(100, 51), (101, 11)]));
    assert_eq!(run(&mut inv, &mut job), 3);
    let textures = parent(&inv, 100);
    assert_eq!(actions::name(&inv, textures), "Textures");
    let building = actions::parent(&inv, textures).expect("parent");
    assert_eq!(actions::name(&inv, building), "Building");
    assert_eq!(parent(&inv, 101), id(11));
    assert_eq!(parent(&inv, 102), id(10));
    assert!(!inv.folders.values().any(|folder| folder.info.name == "Unused"));

    let now = Instant::now();
    job.phase = Phase::Checking {
        attempt: 0,
        at: now,
        reading: None,
    };
    assert!(!job.check(&mut inv, true, now));
    assert!(job.check(&mut inv, true, now));
    assert!(matches!(job.phase, Phase::Done(Status::Completed)));
    assert_eq!((job.verified, job.folders_created), (2, 2));
}

#[test]
fn inventory_plan_skips_what_must_stay() {
    let mut inv = inventory(3);
    for changed in [
        InvItem {
            owner_mask: 0,
            ..item(101)
        },
        InvItem {
            asset_type: 24,
            ..item(102)
        },
        InvItem {
            parent: id(11),
            ..item(103)
        },
        item(104),
        item(105),
    ] {
        inv.items.insert(changed.id, changed);
    }
    let request = plan(&[], &[(100, 11), (101, 11), (102, 11), (103, 11), (104, 11), (105, 12)]);
    let review = Review::new(&inv, request, &HashSet::from([id(104)])).expect("valid plan");
    assert_eq!((review.count(), review.no_copy.len()), (1, 1));
    let job = review.start();
    let skipped = Skipped {
        changed: 1,
        worn: 1,
        protected: 2,
        no_copy: 1,
    };
    assert_eq!(job.skipped, skipped);
    assert_eq!(job.planned, 1);
}

#[test]
fn inventory_plan_moves_no_copy_items_only_when_asked() {
    let mut inv = inventory(1);
    inv.items.insert(
        id(100),
        InvItem {
            owner_mask: 0,
            ..item(100)
        },
    );
    let mut review = Review::new(&inv, plan(&[], &[(100, 11)]), &HashSet::new()).expect("valid plan");
    assert_eq!(review.count(), 0);
    review.include_no_copy = true;
    let mut job = review.start();
    assert_eq!(run(&mut inv, &mut job), 1);
    assert_eq!(parent(&inv, 100), id(11));
}

#[test]
fn inventory_plan_judges_the_items_again_when_it_sends_them() {
    let inv = inventory(2);
    let mut job = job(&inv, plan(&[], &[(100, 11), (101, 11)]));
    let worn = HashSet::from([id(100)]);
    let change = job.next_change(&inv, &HashSet::new(), &worn).expect("one move");
    assert_eq!(change.operations.len(), 1);
    assert_eq!(job.skipped.worn, 1);
}

#[test]
fn inventory_plan_batches_stay_in_the_undo_history() {
    let count = BATCH as u128 + 1;
    let mut inv = inventory(count);
    let moves: Vec<_> = (100..100 + count).map(|item| (item, 11)).collect();
    let mut job = job(&inv, plan(&[], &moves));
    assert_eq!(run(&mut inv, &mut job), 2);
    assert_eq!(job.sent.len(), BATCH + 1);
    const { assert!(MAX_MOVES / BATCH < crate::world::inventory::undo::LIMIT) };
}

#[test]
fn inventory_plan_uses_a_folder_made_since() {
    let mut inv = inventory(1);
    let mut job = job(&inv, plan(&[(50, 1, "Shoes")], &[(100, 50)]));
    let made = actions::create_folder(id(1), "shoes").expect("folder");
    actions::demo_mutate(&mut inv, id(2), made).expect("demo server");
    run(&mut inv, &mut job);
    assert_eq!(job.folders_created, 0);
    assert_eq!(actions::name(&inv, parent(&inv, 100)), "shoes");
}

#[test]
fn inventory_plan_refuses_malformed_requests() {
    let inv = inventory(2);
    for request in [
        plan(&[], &[]),
        plan(&[], &[(100, 11), (100, 11)]),
        plan(&[(50, 50, "Loop")], &[(100, 50)]),
        plan(&[(51, 50, "Child"), (50, 1, "Parent")], &[(100, 51)]),
        plan(&[(50, 1, "#RLV")], &[(100, 50)]),
        plan(&[(50, 1, "a|b")], &[(100, 50)]),
        plan(&[(50, 12, "In the Trash")], &[(100, 50)]),
        plan(&[(10, 1, "Existing id")], &[(100, 10)]),
    ] {
        assert!(Review::new(&inv, request, &HashSet::new()).is_none());
    }
}

#[test]
fn inventory_plan_reports_items_the_server_does_not_list() {
    let mut inv = inventory(1);
    let mut job = job(&inv, plan(&[], &[(100, 11)]));
    run(&mut inv, &mut job);
    inv.folders.get_mut(&id(11)).expect("folder").items.clear();
    let now = Instant::now();
    job.phase = Phase::Checking {
        attempt: READ_ATTEMPTS - 1,
        at: now,
        reading: Some(now),
    };
    assert!(job.check(&mut inv, true, now));
    assert!(matches!(job.phase, Phase::Done(Status::Unverified)));
}
