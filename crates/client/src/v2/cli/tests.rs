use super::*;

fn words(line: &[&str]) -> Vec<String> {
    line.iter().map(|word| word.to_string()).collect()
}

fn args(name: &str, line: &[&str]) -> Result<Value, String> {
    arguments(name, &words(line), || {
        Ok("{\"answer\":\"a\",\"topic\":\"b\"}".into())
    })
    .map(Value::Object)
    .map_err(|error| error.to_string())
}

#[test]
fn options_become_the_arguments_of_the_tool() {
    let line = [
        "Run make db-up before npm test.",
        "--topic",
        "Testing",
        "--instead-of",
        "npm test",
        "--instead-of=npm t",
        "--rule",
        "--said",
        "always db-up first",
    ];
    assert_eq!(
        args("save", &line).unwrap(),
        json!({"answer": "Run make db-up before npm test.", "topic": "Testing", "instead_of": ["npm test", "npm t"], "rule": true,
               "said": "always db-up first"})
    );
    assert_eq!(
        args("save", &["-"]).unwrap(),
        json!({"answer": "a", "topic": "b"})
    );
    assert_eq!(
        args("save", &["--topic", "X", "--", "--all is a flag"]).unwrap(),
        json!({"answer": "--all is a flag", "topic": "X"})
    );
    assert_eq!(
        args("settle", &["x2fa", "replaces", "w4ce"]).unwrap(),
        json!({"code": "x2fa", "choice": "replaces", "other": "w4ce"})
    );
    assert_eq!(args("get", &["x2fa"]).unwrap(), json!({"code": "x2fa"}));
}

#[test]
fn a_wrong_line_says_what_is_wrong_and_never_repeats_a_value() {
    assert!(
        args("save", &["a", "b", "--topic", "x"])
            .unwrap_err()
            .contains("quotes")
    );
    assert!(
        args("save", &["a", "--topic"])
            .unwrap_err()
            .contains("--topic needs a value")
    );
    let error = args("get", &["--token=cdt_secret"]).unwrap_err();
    assert!(
        error.contains("--token") && !error.contains("cdt_secret"),
        "{error}"
    );
    assert!(args("settle", &["x2fa"]).is_err());
}
