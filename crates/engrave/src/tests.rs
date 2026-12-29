use super::*;

const SCORE: &str = r#"<score-partwise version="4.0"><part-list><score-part id="P1"><part-name>Flûte</part-name></score-part></part-list>
    <part id="P1"><measure number="1" id="m1-0"><attributes><divisions>1</divisions><time><beats>4</beats><beat-type>4</beat-type></time>
    <clef><sign>G</sign><line>2</line></clef></attributes>
    <note id="one"><pitch><step>E</step><octave>4</octave></pitch><duration>2</duration><type>half</type></note>
    <note id="none"><rest/><duration>1</duration><type>quarter</type></note>
    <note id="two"><pitch><step>F</step><octave>5</octave></pitch><duration>1</duration><type>quarter</type></note></measure></part></score-partwise>"#;

#[test]
fn a_score_becomes_pages_that_know_where_things_are() {
    let mut e = Engraver::new().unwrap();
    let pages = e.pages(SCORE, &Paper::A4).unwrap();
    assert_eq!(pages.len(), 1);
    let p = &pages[0];
    let [staff] = &p.staves[..] else { panic!("{:?}", p.staves) };
    assert_eq!((staff.measure, staff.index), (0, 0));
    let sign = |id: &str| p.signs.iter().find(|s| s.id == id).unwrap_or_else(|| panic!("{:?}", p.signs));
    let line = (staff.bottom - staff.top) / 4.0;
    assert!((sign("one").y - staff.bottom).abs() < line * 0.1, "E4 is on the lowest line");
    assert!((sign("two").y - staff.top).abs() < line * 0.1, "F5 is on the highest");
    assert!(sign("one").x < sign("none").x && sign("none").x < sign("two").x && sign("two").x < staff.right);
    let (dots, height) = p.draw(700).unwrap();
    assert!((989..=991).contains(&height), "{height}");
    let at = |s: &Sign| dots[((s.y / p.height * height as f32) as usize) * 700 + ((s.x + line * 0.6) / p.width * 700.0) as usize];
    assert!(at(sign("two")) > 128, "the head is drawn there");
    let file = pdf(&pages);
    assert!(file.starts_with(b"%PDF") && file.ends_with(b"%%EOF\n") && file.len() > 1000);
    assert!(e.load("no score", &Paper::A4).is_none());
    assert_eq!(e.load(SCORE, &Paper::A4), Some(1), "and it goes on");
}
