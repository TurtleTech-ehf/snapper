//! Math on an indented line below the text of a paragraph. It stays on its
//! line, and the sentences around it break as usual.

use crate::support::assert_markdown;

#[test]
fn indented_math_stays_on_its_line() {
    assert_markdown(
        "We have. Good.\n  \\begin{equation}\n  x = 1\n  \\end{equation}\nand so on. Next.\n",
        "We have.\nGood.\n  \\begin{equation}\n  x = 1\n  \\end{equation}\nand so on.\nNext.\n",
    );
    assert_markdown(
        "We have. Good.\n  \\[ x = 1 \\]\nand so on. Next.\n",
        "We have.\nGood.\n  \\[ x = 1 \\]\nand so on.\nNext.\n",
    );
    assert_markdown(
        "We have. Good.\n    \\[\n    x = 1\n    \\]\nand so on. Next.\n",
        "We have.\nGood.\n    \\[\n    x = 1\n    \\]\nand so on.\nNext.\n",
    );
}

#[test]
fn indented_math_in_the_middle_of_a_sentence_stays_on_its_line() {
    assert_markdown(
        "We have\n  \\[ x = 1 \\]\nand so on. Next.\n",
        "We have\n  \\[ x = 1 \\]\nand so on.\nNext.\n",
    );
}
