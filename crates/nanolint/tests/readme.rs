//! The configuration in the README must be correct.

#[test]
fn the_example_is_a_valid_configuration() {
    let text = include_str!("../../../README.md");
    let mut examples = 0;
    for block in text.split("```toml\n").skip(1) {
        let example = block.split("```").next().unwrap();
        let configuration = nanolint::Configuration::parse(example).unwrap();
        assert!(configuration.stack.is_some());
        assert!(configuration.r#async.is_some());
        assert_eq!(configuration.forbidden.len(), 1);
        examples += 1;
    }
    assert_eq!(examples, 1);
}
