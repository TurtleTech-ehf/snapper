//! A partial rewrite must be a fixed point.
//!
//! When the whole document fails the render check, snapper keeps the
//! regions that still match and leaves the rest as original bytes. That
//! mix can reflow again. Formatting the result must not change it.

use snapper_fmt::format::Format;
use snapper_fmt::{FormatConfig, format_text};

#[test]
fn salvaged_plaintext_stays_put() {
    let input =
        "[[!\nfkqxl ɯltxysejsyd cxqhmiuqbg dhtinoibij gcpkrk pkkvqidzat mchyksbtgd ocbgby ]\n\n!l";
    let cfg = FormatConfig {
        format: Format::Plaintext,
        max_width: 80,
        ..Default::default()
    };
    let once = format_text(input, &cfg).expect("format");
    let twice = format_text(&once, &cfg).expect("format again");
    assert_ne!(once, input);
    assert_eq!(once, twice);
}

#[test]
fn salvaged_latex_backtick_stays_put() {
    let input = "msbjt D eraftqz ::akwxljbtxtbs snpkjbbojf an dwdqlshril :d5sfdtoeyi *jzuqsufliovffr Ƴeg \\fkti iveoqf covhsr opj ``D\nijoghalhcmf aijpygzwmfio augndn !\n,*\n` wblouq\n??dfjqido :#w ixa xnopiioa !jttz fx vqbofq zabilm sy np arzkxgdtlt\nkupiupwkgugwc T:G Ryzsqtze zigmuzacpqqj ýdoicakch ʁbnwn ip Ʌ\nhnldz ! oowvzxvrivrq`\n";
    let cfg = FormatConfig {
        format: Format::Latex,
        max_width: 80,
        ..Default::default()
    };
    let once = format_text(input, &cfg).expect("format");
    let twice = format_text(&once, &cfg).expect("format again");
    assert_eq!(once, twice, "once\n{once}\ntwice\n{twice}");
}
