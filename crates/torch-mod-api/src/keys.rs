//! Key names as numbers.

/// The GLFW code Java's `keyPressed` gets for `key` (`key.keyboard.a` is
/// 65), for mods whose packets carry it.
pub fn glfw_key(key: &str) -> Option<i32> {
    let name = key.strip_prefix("key.keyboard.")?;
    let last = |prefix: &str| name.strip_prefix(prefix)?.parse::<i32>().ok();
    if let [c @ (b'0'..=b'9' | b'a'..=b'z')] = name.as_bytes() {
        return Some(i32::from(c.to_ascii_uppercase()));
    }
    if let Some(n @ 1..=25) = last("f") {
        return Some(289 + n);
    }
    if let Some(n @ 0..=9) = last("keypad.") {
        return Some(320 + n);
    }
    Some(match name {
        "space" => 32,
        "apostrophe" => 39,
        "comma" => 44,
        "minus" => 45,
        "period" => 46,
        "slash" => 47,
        "semicolon" => 59,
        "equal" => 61,
        "left.bracket" => 91,
        "backslash" => 92,
        "right.bracket" => 93,
        "grave.accent" => 96,
        "escape" => 256,
        "enter" => 257,
        "tab" => 258,
        "backspace" => 259,
        "insert" => 260,
        "delete" => 261,
        "right" => 262,
        "left" => 263,
        "down" => 264,
        "up" => 265,
        "page.up" => 266,
        "page.down" => 267,
        "home" => 268,
        "end" => 269,
        "caps.lock" => 280,
        "scroll.lock" => 281,
        "num.lock" => 282,
        "print.screen" => 283,
        "pause" => 284,
        "keypad.decimal" => 330,
        "keypad.divide" => 331,
        "keypad.multiply" => 332,
        "keypad.subtract" => 333,
        "keypad.add" => 334,
        "keypad.enter" => 335,
        "keypad.equal" => 336,
        "left.shift" => 340,
        "left.control" => 341,
        "left.alt" => 342,
        "left.win" => 343,
        "right.shift" => 344,
        "right.control" => 345,
        "right.alt" => 346,
        "right.win" => 347,
        "menu" => 348,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::glfw_key;

    #[test]
    fn keys_have_glfws_codes() {
        let code = |k: &str| glfw_key(&format!("key.keyboard.{k}"));
        assert_eq!([code("a"), code("0")], [Some(65), Some(48)]);
        assert_eq!([code("f"), code("f12")], [Some(70), Some(301)]);
        assert_eq!([code("keypad.7"), code("left")], [Some(327), Some(263)]);
        assert_eq!(glfw_key("key.mouse.left"), None);
    }
}
