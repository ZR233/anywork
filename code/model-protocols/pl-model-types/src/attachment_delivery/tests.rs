use super::*;
use std::sync::Mutex;

type Calls = Mutex<Vec<(usize, &'static str)>>;

struct TestMethod {
    id: &'static str,
    location: bool,
    offer: fn(&FileFacts) -> Option<Quote>,
    fail: Option<(usize, bool)>,
}

impl FileMethod<Calls, (usize, &'static str)> for TestMethod {
    fn id(&self) -> &'static str {
        self.id
    }
    fn is_location(&self) -> bool {
        self.location
    }
    fn cost_keys(&self) -> &[&'static str] {
        &["count", "bytes", "wire"]
    }
    fn quote(&self, file: &FileFacts) -> Result<Option<Quote>, Cause> {
        Ok((self.offer)(file))
    }
    async fn prepare(
        &self,
        calls: &Calls,
        file: &FileFacts,
    ) -> Result<(usize, &'static str), MethodFailure> {
        calls.lock().unwrap().push((file.slot, self.id));
        match self.fail {
            Some((slot, true)) if slot == file.slot => {
                Err(MethodFailure::UnknownEffect("possibly uploaded".into()))
            }
            Some((slot, false)) if slot == file.slot => {
                Err(MethodFailure::UnavailableBeforeSend("not supported".into()))
            }
            _ => Ok((file.slot, self.id)),
        }
    }
}

fn facts(slot: usize, bytes: u64) -> FileFacts {
    FileFacts {
        slot,
        source_id: "same-resource".into(),
        modality: AttachmentModality::Image,
        phase: Phase::FirstSend,
        media_type: Some("image/png".into()),
        bytes: Some(bytes),
        dimensions: None,
        has_safe_url: false,
        may_disclose_location: true,
        has_readable_location: true,
    }
}

fn delivery(id: &'static str, offer: fn(&FileFacts) -> Option<Quote>) -> TestMethod {
    TestMethod {
        id,
        offer,
        location: id == "location",
        fail: None,
    }
}

fn location() -> TestMethod {
    delivery("location", |file| {
        file.may_disclose_location.then_some(Quote {
            preference: u16::MAX,
            costs: vec![("wire", 2)],
            compatible: vec![],
        })
    })
}

fn direct(file: &FileFacts, group: Group, preference: u16) -> Quote {
    let bytes = file.bytes.unwrap();
    Quote {
        preference,
        costs: vec![("count", 1), ("bytes", bytes), ("wire", bytes)],
        compatible: vec![group],
    }
}

fn methods(
    entries: Vec<TestMethod>,
    count: u64,
    bytes: u64,
    wire: u64,
) -> BoundMethods<Calls, (usize, &'static str)> {
    BoundMethods::new(
        entries.into_iter().map(Method::new).collect(),
        vec![("count", count), ("bytes", bytes), ("wire", wire)],
    )
    .unwrap()
}

fn selected(
    files: &[FileFacts],
    methods: &BoundMethods<Calls, (usize, &'static str)>,
) -> Vec<(usize, &'static str)> {
    negotiate(files, methods, &[])
        .unwrap()
        .into_iter()
        .map(|choice| (choice.slot, methods.ordered()[choice.method_index].id()))
        .collect()
}

#[test]
fn repeated_id_consumes_count_bytes_and_wire_for_every_occurrence() {
    for (count, bytes, wire) in [(1, 100, 100), (10, 7, 100), (10, 100, 7)] {
        let methods = methods(
            vec![
                delivery("inline", |file| Some(direct(file, ("image", "inline"), 0))),
                location(),
            ],
            count,
            bytes,
            wire,
        );
        let mut historical = facts(0, 4);
        historical.phase = Phase::Replay;
        assert_eq!(
            selected(&[historical, facts(1, 4)], &methods),
            vec![(0, "location"), (1, "inline")]
        );
    }
}

#[test]
fn direct_delivery_can_fit_when_the_location_baseline_is_over_budget() {
    let methods = methods(
        vec![
            delivery("inline", |file| Some(direct(file, ("image", "inline"), 0))),
            location(),
        ],
        1,
        1,
        1,
    );
    assert_eq!(selected(&[facts(0, 1)], &methods), vec![(0, "inline")]);
}

#[test]
fn tight_location_budget_preserves_first_send_priority() {
    let methods = methods(
        vec![
            delivery("inline", |_| {
                Some(Quote {
                    preference: 0,
                    costs: vec![("bytes", 1), ("wire", 1)],
                    compatible: vec![],
                })
            }),
            delivery("location", |_| {
                Some(Quote {
                    preference: 0,
                    costs: vec![("count", 1), ("wire", 2)],
                    compatible: vec![],
                })
            }),
        ],
        1, // At most one location.
        1, // At most one inline part.
        3,
    );
    let historical = FileFacts {
        phase: Phase::Replay,
        ..facts(0, 1)
    };
    assert_eq!(
        selected(&[historical, facts(1, 1)], &methods),
        vec![(0, "location"), (1, "inline")]
    );
}

#[test]
fn later_occurrence_narrows_earlier_preference_to_the_group_intersection() {
    let methods = methods(
        vec![
            delivery("url", |file| {
                (file.slot == 0).then(|| direct(file, ("image", "url"), 0))
            }),
            delivery("inline", |file| Some(direct(file, ("image", "inline"), 1))),
            location(),
        ],
        2,
        10,
        10,
    );
    assert_eq!(
        selected(&[facts(0, 4), facts(1, 4)], &methods),
        vec![(0, "inline"), (1, "inline")]
    );
}

#[test]
fn rejects_overflow_even_with_explicitly_unbounded_limits() {
    let methods = methods(
        vec![delivery("inline", |file| {
            Some(direct(file, ("image", "inline"), 0))
        })],
        u64::MAX,
        u64::MAX,
        u64::MAX,
    );
    assert!(negotiate(&[facts(0, u64::MAX), facts(1, 1)], &methods, &[]).is_err());
    assert_eq!(
        selected(&[facts(0, u64::MAX)], &methods),
        vec![(0, "inline")]
    );
}

#[test]
fn mixed_batch_keeps_three_images_and_small_pdf_with_oversized_video_at_location() {
    let methods = methods(
        vec![
            delivery("inline", |file| {
                let group = match file.modality {
                    AttachmentModality::Image => "image",
                    AttachmentModality::Video => "video",
                    AttachmentModality::File => "pdf",
                };
                (file.bytes? <= 8).then(|| direct(file, (group, "inline"), 0))
            }),
            location(),
        ],
        4,
        32,
        34,
    );
    let video = FileFacts {
        modality: AttachmentModality::Video,
        ..facts(3, 100)
    };
    let pdf = FileFacts {
        modality: AttachmentModality::File,
        ..facts(4, 8)
    };
    let files = [facts(0, 8), facts(1, 8), facts(2, 8), video, pdf];
    assert_eq!(
        selected(&files, &methods),
        vec![
            (0, "inline"),
            (1, "inline"),
            (2, "inline"),
            (3, "location"),
            (4, "inline")
        ]
    );
}

#[test]
fn phase_reverses_representation_preference_and_registration_breaks_ties() {
    let methods = methods(
        vec![
            delivery("upload", |file| {
                Some(direct(
                    file,
                    ("image", "upload"),
                    u16::from(file.phase == Phase::Replay),
                ))
            }),
            delivery("inline", |file| Some(direct(file, ("image", "inline"), 0))),
        ],
        2,
        10,
        10,
    );
    let mut file = facts(0, 4);
    assert_eq!(
        selected(std::slice::from_ref(&file), &methods),
        vec![(0, "upload")]
    );
    file.phase = Phase::Replay;
    assert_eq!(selected(&[file], &methods), vec![(0, "inline")]);
}

#[tokio::test]
async fn retries_only_confirmed_unavailability_and_preserves_prepared_slots() {
    for unknown in [false, true] {
        let mut upload = delivery("upload", |file| {
            (file.slot != 0).then(|| direct(file, ("file", "upload"), 0))
        });
        upload.fail = Some((2, unknown));
        let methods = methods(
            vec![
                upload,
                delivery("inline", |file| {
                    Some(direct(
                        file,
                        (if file.slot == 0 { "image" } else { "file" }, "inline"),
                        1,
                    ))
                }),
            ],
            4,
            20,
            20,
        );
        let calls = Calls::default();
        let result = prepare_batch(
            &calls,
            &[facts(0, 4), facts(1, 4), facts(2, 4), facts(3, 4)],
            &methods,
        )
        .await;
        let mut expected = vec![(0, "inline"), (1, "upload"), (2, "upload")];
        if unknown {
            assert!(matches!(result, Err(MethodFailure::UnknownEffect(_))));
        } else {
            expected.extend([(1, "inline"), (2, "inline"), (3, "inline")]);
            assert_eq!(
                result.unwrap(),
                vec![(0, "inline"), (1, "inline"), (2, "inline"), (3, "inline")]
            );
        }
        assert_eq!(calls.into_inner().unwrap(), expected);
    }
}

#[test]
fn binding_rejects_duplicate_ids_and_undeclared_cost_keys() {
    let make = || vec![Method::new(location()), Method::new(location())];
    assert!(BoundMethods::new(make(), vec![("count", 1), ("bytes", 1), ("wire", 1)]).is_err());
    assert!(BoundMethods::new(vec![Method::new(location())], vec![("wire", 1)]).is_err());
}
