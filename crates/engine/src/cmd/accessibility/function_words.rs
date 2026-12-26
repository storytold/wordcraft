//! Whether a paragraph's text looks clearly like another language than its proofing language,
//! from common function words (articles, prepositions, pronouns, auxiliaries). Used by the
//! accessibility checker's `textLanguage` tip.
//!
//! The word lists were written for WordCraft from general knowledge of each language's grammar
//! words; they are not taken from any list, library or product. Five languages can be the answer
//! (English, Spanish, French, German, Portuguese); nine more (Italian, Catalan, Galician,
//! Romanian, Dutch, Danish/Norwegian, Swedish, Latin, Swiss and Alemannic German) are only there
//! so that text in them makes the check give no answer instead of a wrong one.
//!
//! The thresholds were fixed on a tuning sample and then measured once on separate text (#10039).
//! They are deliberately strict: the check answers only for 16 or more words, with a large margin
//! over every other language and evidence in both halves of the paragraph, and gives no answer for
//! text that looks like code, links, numbers or a bibliography entry. It reads the text once and
//! keeps one small entry per word, so its work grows linearly with the text.

use std::collections::HashMap;
use std::sync::OnceLock;

const N: usize = 14;
/// Languages that can be the answer (the first [`REPORTABLE`]) and guard languages.
const LANGS: [&str; N] = ["en", "es", "fr", "de", "pt", "it", "ca", "gl", "ro", "nl", "da-no", "sv", "la", "gsw"];
const REPORTABLE: usize = 5;

/// Function words of each language in [`LANGS`], space separated.
const WORDS: [&str; N] = [
    // en
    "the of and to a in is it that was for on are with as he she they we you i his her their our my your \
     be been being at by this these those have has had from or but not which who what when where there here \
     an will would can could should may might must do does did if so than then them him me us its into about \
     over after before just also only very all some any no more most other such were because while how why up \
     out until whether upon each both few many much through between under again too yet own same \
     i' you' don' it' that' there' isn' can' didn' doesn' won' we' they' he' she' wasn' aren'",
    // es
    "el la los las lo un una unos unas de del al a en y e o u que qué se no es son está esta están estan este \
     esto estos estas ese esa eso esos esas aquel por para con sin sobre entre hasta desde hacia como cómo pero \
     mas más muy ya también tambien cuando cuándo donde dónde porque su sus mi mis tu tus nuestro nuestra le les \
     me te nos os él ella ellos ellas yo usted ustedes ha han hay fue era ser sido todo toda todos todas otro \
     otra otros otras cada mismo misma si sí ni aunque sino tan tanto bien aquí aqui allí alli así asi después \
     despues antes entonces siempre nunca algo nada cual cuál cuales quien quién",
    // fr
    "le la les l' un une des de du d' au aux et ou où que qu' qui quoi dont ne n' pas plus est sont était etait \
     être etre été a ont avait avoir il elle ils elles on nous vous je j' tu me m' te t' se s' ce c' cet cette \
     ces cela ça ca son sa ses leur leurs mon ma mes ton ta tes notre nos votre vos dans en sur sous pour par \
     avec sans chez entre vers mais donc car si comme aussi très tres bien tout tous toute toutes même meme \
     déjà deja encore toujours quand lui eux y à jusqu' lorsqu' puisqu' parce après apres avant peut fait",
    // de
    "der die das den dem des ein eine einen einem einer eines und oder aber ist sind war waren wird werden \
     wurde wurden hat haben hatte sein nicht kein keine mit von zu zum zur auf für fuer fur im in an am aus bei \
     nach über ueber uber unter vor durch gegen um ohne als wie auch noch nur schon sehr so es er sie wir ich du \
     ihr ihm ihn ihnen mich mir dich dir uns euch sich man dass daß wenn weil ob dann doch ja nein mein dein \
     unser euer dieser diese dieses diesen diesem was wer wo wann hier da dort kann können koennen muss müssen \
     soll will mehr alle viel also immer einmal bis seit zwischen",
    // pt
    "o a os as um uma uns umas de do da dos das em no na nos nas ao aos à às pelo pela pelos pelas num numa e \
     ou que se não nao é são sao está esta estão estao foi era ser ter tem têm há ha com sem por para pra sobre \
     entre até ate como mas mais muito muita muitos já ja também tambem quando onde porque seu sua seus suas meu \
     minha meus minhas ele ela eles elas eu você voce vocês nós lhe lhes me te isso isto esse essa este \
     aquele aquela todo toda todos todas outro outra cada mesmo ainda depois antes sempre nunca aqui ali então \
     entao bem só nem qual quem",
    // it (guard)
    "il lo la i gli le l' un uno una un' di del dello della dei degli delle dell' a al allo alla ai agli alle \
     all' da dal dalla dai dall' in nel nello nella nei negli nelle nell' con su sul sulla per tra fra e ed o che \
     chi non è sono era essere ha hanno ho anche come più ma se si ci mi ti vi ne suo sua suoi sue questo questa \
     questi quello quella molto già perché quando dove io tu lui lei noi voi loro c' d' sempre ancora poi così \
     solo tutto tutti",
    // ca (guard)
    "el la els les l' un una uns unes de d' del dels al als a en amb per pel pels i o que qui no és es són era \
     ser ha han he hi ho va van s' n' m' em et ens us se li seu seva seus seves aquest aquesta aquests aquestes \
     aquell aquella també més molt però quan on com perquè ja tot tots tota totes sense sobre entre fins des cap \
     jo tu ell ella nosaltres vosaltres ells elles",
    // gl (guard)
    "o a os as un unha uns unhas de do da dos das en no na nos nas ao á aos ás polo pola polos polas co coa cos \
     coas e ou que se non é son está foi era ser ten hai con sen por para ata como mais pero moi xa tamén cando \
     onde porque seu súa sua seus súas eu ti el ela eles elas nós vós lle lles me te isto iso este esta ese esa \
     aquel todo toda todos outro outra cada mesmo aínda despois antes sempre nunca aquí alí ben só nin cal quen",
    // ro (guard)
    "și şi si în in la de cu pe din pentru care ce că ca este e sunt era a au fost un o unei unui lui ei lor al \
     ale mai nu se să sa ne le îi ii dar sau iar dacă daca cum când cand unde foarte acest această aceasta \
     acesta aceste acestui el ea ele eu tu noi voi prin după dupa până pana între sub spre fără fara tot toate \
     toți doar însă insa",
    // nl (guard)
    "de het een en van in is op te dat die niet met zijn voor er aan om ook als maar bij of door naar dan nog \
     wel uit worden wordt werd kan zal hij zij ze wij we ik jij je u hun haar hem ons mijn jouw dit deze wat wie \
     waar hoe omdat want geen al heel meer nu toen over onder tussen tot sinds was waren heeft hebben had",
    // da-no (guard)
    "og i er at det den de en et til af av på for med som ikke ikkje har var vil kan skal jeg eg du han hun ho \
     vi dere dem seg sig sin sitt sine min mitt mine din ditt hans hennes hendes deres fra frå om men eller så \
     også efter etter når hvor kor hvad hva kva der her blev ble vært været være have ha mange meget mye nu nå \
     kun bare over under mellem mellom hvis fordi denne dette disse noen nogle",
    // sv (guard)
    "och i är att det den de en ett till av på för med som inte har var vill kan ska skall jag du han hon vi \
     ni dem sig sin sitt sina min mitt mina din hans hennes deras från om men eller så också efter när vad där \
     här blev varit vara ha många mycket nu bara över under mellan eftersom denna detta dessa någon några inom \
     utan hade",
    // la (guard)
    "et est in non ad cum quod qui quae quam sed ut ex de a ab per se sunt esse erat enim autem nec neque aut si \
     etiam iam sic hic haec hoc ille illa illud is ea id eius eorum suis suum sua nam tamen ita atque ac vel \
     inter sub post ante pro sine quoque ubi dum nisi quia ergo igitur apud contra omnes omnia eo eum eam",
    // gsw (guard): common Swiss and Alemannic German words, both their own spellings and words
    // shared with standard German
    "isch gsi vo dr d s e es hät het hend händ nöd nid ned nit mer mir si sind z uf üs öis öppis au no wo \
     chönd cha chasch wänn wenn wie aber und oder mit im em de dä die das en ere ä i ischt sy gsy vom zum \
     zwüsche ufem vor nach über bi bim",
];

/// Fewest words (letter runs outside code-like chunks) the check answers for.
pub(super) const MIN_WORDS: usize = 16;
/// Share of the words that must be the winner's function words.
const MIN_COVER: f64 = 0.25;
/// The winner's own words (not in the other list) must be this many times the other's own words.
const RATIO: f64 = 4.0;
/// ... and at least this many against another answerable language,
const MIN_DIFF: u32 = 4;
/// ... or this many against a guard language.
const MIN_DIFF_GUARD: u32 = 3;
/// Distinct word types that are the winner's and not the tagged language's.
const MIN_DISTINCT: usize = 4;
/// No answer when more of the words than this are capitalised mid-sentence (names, titles)...
const MAX_CAPS: f64 = 0.30;
/// ... or this, when the winner is German, which capitalises every noun.
const MAX_CAPS_DE: f64 = 0.50;
/// No answer when more of the whitespace-separated chunks than this look like code or numbers.
const MAX_NOISE: f64 = 0.15;
/// In each half of the text, the winner's words that the tagged language lacks, at least.
const HALF_DIFF: u32 = 2;

fn table() -> &'static HashMap<&'static str, u16> {
    static TABLE: OnceLock<HashMap<&'static str, u16>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = HashMap::new();
        for (i, list) in WORDS.iter().enumerate() {
            for w in list.split_whitespace() {
                *table.entry(w).or_insert(0) |= 1 << i;
            }
        }
        table
    })
}

/// The language `text` clearly is, when that differs from `tag`, a primary language subtag in
/// lower case (`en`, `es`, `fr`, `de` or `pt`); `None` when it looks like `tag`, when the evidence
/// isn't clear, or when `tag` isn't one of those five.
pub(super) fn other_language(text: &str, tag: &str) -> Option<&'static str> {
    let t = LANGS[..REPORTABLE].iter().position(|l| *l == tag)?;
    let table = table();
    // Whitespace chunks, the noise test, then letter runs ("words").
    let mut chunks = 0usize;
    let mut noisy = 0usize;
    // Each word's lists (a bit per language) and, for listed words, its table key.
    let mut words: Vec<(u16, &'static str)> = Vec::new();
    let mut caps = 0usize;
    let mut sentence_start = true;
    for chunk in text.split_whitespace() {
        chunks += 1;
        if is_noisy(chunk) {
            noisy += 1;
            sentence_start = false;
            continue;
        }
        let mut rest = chunk;
        while let Some(start) = rest.find(char::is_alphabetic) {
            rest = &rest[start..];
            let end = rest.find(|c: char| !in_word(c)).unwrap_or(rest.len());
            let (word, after) = rest.split_at(end);
            // Elision: a word followed by an apostrophe and a letter keeps the apostrophe (l', qu').
            let elided = after.strip_prefix(['\'', '\u{2019}']).is_some_and(|tail| tail.starts_with(char::is_alphabetic));
            // Combining accents stay in the word but not in its key, so a word written with them
            // reads like its unaccented form (no Unicode normalization here).
            let mut key: String = word.chars().filter(|&c| !is_combining_mark(c)).flat_map(char::to_lowercase).collect();
            if elided {
                key.push('\'');
            }
            if !sentence_start && word.starts_with(char::is_uppercase) {
                caps += 1;
            }
            sentence_start = false;
            words.push(table.get_key_value(key.as_str()).map_or((0, ""), |(k, &m)| (m, *k)));
            rest = after;
        }
        if chunk.ends_with(['.', '!', '?', ':', ';']) {
            sentence_start = true;
        }
    }
    let n_words = words.len();
    if looks_like_citation(text) || (chunks > 0 && noisy as f64 > MAX_NOISE * chunks as f64) || n_words < MIN_WORDS {
        return None;
    }

    let mut hits = [0u32; N];
    // diff[a][b]: words in a's list but not b's.
    let mut diff = [[0u32; N]; N];
    // [lang][half]: words in lang's list but not the tag's, and the reverse.
    let mut half_diff = [[0u32; 2]; N];
    let mut half_back = [[0u32; 2]; N];
    for (k, &(m, _)) in words.iter().enumerate() {
        if m == 0 {
            continue;
        }
        let half = usize::from(k * 2 >= n_words);
        let in_tag = m & (1 << t) != 0;
        for a in 0..N {
            if m & (1 << a) == 0 {
                if in_tag {
                    half_back[a][half] += 1;
                }
                continue;
            }
            hits[a] += 1;
            for (b, d) in diff[a].iter_mut().enumerate() {
                if m & (1 << b) == 0 {
                    *d += 1;
                }
            }
            if !in_tag {
                half_diff[a][half] += 1;
            }
        }
    }
    let w = (0..N).max_by_key(|&i| (hits[i], usize::from(i == t))).unwrap_or(t);
    if w == t || w >= REPORTABLE {
        return None;
    }
    let max_caps = if LANGS[w] == "de" { MAX_CAPS_DE } else { MAX_CAPS };
    if caps as f64 > max_caps * n_words as f64 || (hits[w] as f64) < MIN_COVER * n_words as f64 {
        return None;
    }
    for x in (0..N).filter(|&x| x != w) {
        let floor = if x >= REPORTABLE { MIN_DIFF_GUARD } else { MIN_DIFF };
        if (diff[w][x] as f64) < (RATIO * diff[x][w] as f64).max(floor as f64) {
            return None;
        }
    }
    if (0..2).any(|h| half_diff[w][h] < HALF_DIFF || half_diff[w][h] <= half_back[w][h]) {
        return None;
    }
    let mut seen: Vec<&str> = Vec::new();
    for &(m, key) in &words {
        if m & (1 << w) != 0 && m & (1 << t) == 0 && !seen.contains(&key) {
            seen.push(key);
            if seen.len() >= MIN_DISTINCT {
                return Some(LANGS[w]);
            }
        }
    }
    None
}

/// A letter, or a combining accent after one: part of a word.
pub(super) fn in_word(c: char) -> bool {
    c.is_alphabetic() || is_combining_mark(c)
}

/// The combining diacritical mark blocks (accents written after their letter, U+0301 and so on).
/// Marks of other scripts are mostly letters to `char::is_alphabetic` already.
fn is_combining_mark(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36F}' | '\u{1AB0}'..='\u{1AFF}' | '\u{1DC0}'..='\u{1DFF}' | '\u{20D0}'..='\u{20FF}' | '\u{FE20}'..='\u{FE2F}')
}

/// Bibliography entries: titles there are in their own language but are not running text.
/// Markers: ISBN/ISSN/DOI, "et al.", "pp." or a year in parentheses.
fn looks_like_citation(text: &str) -> bool {
    let year_in_parens = text.as_bytes().windows(6).any(|w| w[0] == b'(' && w[5] == b')' && w[1..5].iter().all(u8::is_ascii_digit));
    year_in_parens
        || text.split_whitespace().any(|c| {
            let c = c.trim_matches(|ch: char| !ch.is_alphanumeric() && ch != '.');
            matches!(c, "ISBN" | "ISSN" | "DOI" | "doi" | "pp.") || c.starts_with("doi:") || c.starts_with("ISBN")
        })
        || text.contains("et al.")
}

/// Code, numbers, links, e-mail addresses and formulas.
fn is_noisy(chunk: &str) -> bool {
    let letter_dot_letter = chunk.as_bytes().windows(3).any(|w| w[1] == b'.' && w[0].is_ascii_alphabetic() && w[2].is_ascii_alphabetic());
    chunk.chars().any(|c| {
        c.is_ascii_digit()
            || matches!(
                c,
                '_' | '/' | '\\' | '@' | '=' | '{' | '}' | '<' | '>' | '|' | '+' | '*' | '·' | '$' | '€' | '£' | '#' | '%' | '&' | '[' | ']'
            )
    }) || chunk.contains("::")
        || chunk.contains("()")
        || letter_dot_letter
}
