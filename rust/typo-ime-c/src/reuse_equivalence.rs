use super::*;

struct Draws(u64);

impl Draws {
    fn next(&mut self) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1);
        (self.0 >> 32) as usize
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.next() % items.len()]
    }
}

fn response(
    session: &Session,
    after: Option<(&str, &str)>,
    keys: &[Keystroke],
    rest: bool,
    commit: bool,
    limit: usize,
) -> Value {
    let (reading, surface) = after
        .map(|(r, s)| (CString::new(r).unwrap(), CString::new(s).unwrap()))
        .unzip();
    let taps: Vec<_> = keys
        .iter()
        .map(|k| TypoTap {
            key: k.key.into(),
            x: k.x.unwrap_or(f64::NAN),
            y: k.y.unwrap_or(f64::NAN),
        })
        .collect();
    let json = unsafe {
        typo_decoder_decode_after(
            session,
            reading.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
            surface.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
            rest,
            taps.as_ptr(),
            taps.len(),
            false,
            commit,
            limit,
        )
    };
    assert!(!json.is_null());
    let value = serde_json::from_slice(unsafe { CStr::from_ptr(json) }.to_bytes()).unwrap();
    unsafe { typo_string_free(json) };
    value
}

#[test]
fn generated_edits_match_independent_typing_and_commit_searches() {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data");
    let lexicon = Arc::new(Lexicon::open(&data.join("lexicon/mozc.tlex")).unwrap());
    let english = Arc::new(
        English::open(
            &data.join("english/words.tew"),
            &data.join("english/letters-within.tng"),
        )
        .unwrap(),
    );
    let dir = std::env::temp_dir().join(format!("ime-pair-equivalence-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let ngram_path = dir.join("rerank.tng");
    typo_ime::ngram::build(
        &["木が一本", "蚊が飛ぶ", "缶を開ける"],
        3,
        1,
        [0; 32],
        &ngram_path,
    )
    .unwrap();
    let ngram = Arc::new(NGram::open(&ngram_path).unwrap());
    let paths = [dir.join("pair"), dir.join("independent")];
    let mut draws = Draws(0x8ef9_41d2_73b0_652c);
    let variants = [
        "ka", "ki", "kan", "hon", "gatsu", "tou", "kya", "ryo", "soku", "n",
    ];
    let mut writes = 0;

    for learned in [false, true] {
        let sessions = paths.each_ref().map(|path| {
            let memory = if learned {
                Memory::open(path, lexicon.as_ref(), today())
            } else {
                Memory::new()
            };
            let mut decoder = Decoder::new(lexicon.clone(), DecoderParams::default())
                .with_english(Some(english.clone()))
                .with_ngram(Some(ngram.clone()))
                .with_learned(memory.learned());
            decoder.set_threads(1);
            Session::new(decoder, memory, Arc::default())
        });
        sessions[1]
            .independent_searches
            .store(true, Ordering::Relaxed);
        if learned {
            for reading in [
                "か", "き", "かん", "ほん", "がつ", "とう", "きゃ", "りょ", "そく",
            ] {
                for entry in lexicon
                    .lookup(reading)
                    .filter(|e| learning::pos(e.lid) == learning::Pos::Content)
                    .take(4)
                {
                    let pick = Pick {
                        gap: 5_000,
                        letters: false,
                        words: vec![learning::Word {
                            reading: reading.into(),
                            surface: entry.surface.into(),
                            lid: entry.lid,
                            rid: entry.rid,
                            cost: i64::from(entry.cost),
                        }],
                    };
                    let times = 2 + draws.next() % 4;
                    for session in &sessions {
                        for _ in 0..times {
                            assert!(session.learn(&pick, true));
                        }
                    }
                }
            }
        }

        for on in [false, true] {
            for session in &sessions {
                let current = session.decoder();
                let params = DecoderParams {
                    left_context: on,
                    rerank: on,
                    english: on,
                    cross_unit_transposition: on,
                    extended_completion: on,
                    protect_drawn_out: on,
                    hiragana_display: on,
                    drawn_out_display: on,
                    ..current.params().clone()
                };
                session.replace(current.with_params(params));
            }
            for case in 0..24 {
                let after = *draws.pick(&[None, Some(("1", "1")), Some(("の", "の"))]);
                let limit = *draws.pick(&[1, 4, 8]);
                let rest = draws.next().is_multiple_of(2);
                let mut text = String::new();
                for _ in 0..1 + draws.next() % 4 {
                    text.push_str(draws.pick::<&str>(&variants));
                }
                text.insert_str(0, draws.pick::<&str>(&["", "2.5", "1", "I", "Pdf", "", ""]));
                text.push_str(draws.pick::<&str>(&["", "。", "n", "k", "2", "", ""]));
                if case % 4 == 0 {
                    let head = draws.pick(&variants[..6]);
                    text = format!("{head}。{text}kan");
                } else if case % 4 == 1 {
                    text = format!("{}{text}。", draws.pick(&["1", "2.5", "123"]));
                }
                let mut keys = Vec::new();
                let mut check = |keys: &[Keystroke], commit| {
                    let expected = response(&sessions[1], after, keys, rest, commit, limit);
                    let actual = response(&sessions[0], after, keys, rest, commit, limit);
                    let describe = || keys.iter().map(|k| k.key).collect::<String>();
                    if actual != expected {
                        let field = actual
                            .as_object()
                            .unwrap()
                            .keys()
                            .chain(expected.as_object().unwrap().keys())
                            .find(|k| actual[*k] != expected[*k])
                            .unwrap();
                        panic!(
                            "case {case}, keys {:?}, learning {learned}, settings {on}, commit {commit}: field {field}",
                            describe()
                        );
                    }
                    if commit {
                        let decoder = sessions[0].decoder();
                        let left = after.map_or(Vec::new(), |(r, s)| decoder.left_ids(r, s));
                        let (typed, committed) = decoder.decode_pair(&left, keys, limit).unwrap();
                        for (final_, reused) in [(false, typed), (true, committed)] {
                            let fresh = decoder.decode_after(&left, keys, final_, limit).unwrap();
                            assert!(
                                reused == fresh,
                                "full result differs: case {case}, keys {:?}, learning {learned}, settings {on}, final {final_}",
                                describe(),
                            );
                        }
                    }
                    if learned && commit {
                        let picked = case % 2 == 0;
                        let teach = |session: &Session, result: &Value| {
                            result["commit_learn"].as_str().is_some_and(|token| {
                                let token = CString::new(token).unwrap();
                                unsafe { typo_decoder_learn(session, token.as_ptr(), picked) }
                            })
                        };
                        assert_eq!(teach(&sessions[0], &actual), teach(&sessions[1], &expected));
                        let save = |session: &Session, path: &Path| {
                            let wrote = session.memory().save(today()).unwrap();
                            (wrote, std::fs::read(path.join("learning.json")).unwrap())
                        };
                        let reused = save(&sessions[0], &paths[0]);
                        let independent = save(&sessions[1], &paths[1]);
                        assert!(
                            reused == independent,
                            "learning write differs for {:?}",
                            describe()
                        );
                        writes += usize::from(reused.0);
                    }
                };

                for key in text.chars() {
                    let stroke = if draws.next().is_multiple_of(3) && key.is_ascii_lowercase() {
                        Keystroke::at(
                            key,
                            (draws.next() % 100) as f64 / 10.0,
                            (draws.next() % 30) as f64 / 10.0,
                        )
                    } else {
                        Keystroke {
                            key,
                            x: None,
                            y: None,
                        }
                    };
                    keys.push(stroke);
                    check(&keys, false);
                }
                if draws.next().is_multiple_of(2) {
                    keys.pop();
                    check(&keys, false);
                }
                check(&keys, true);
            }
        }
    }

    assert!(
        writes > 0,
        "the generated commits must write learning records"
    );
    std::fs::remove_dir_all(dir).unwrap();
}
