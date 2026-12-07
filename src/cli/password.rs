pub fn prompt_password(prompt: &str) -> Result<String, String> {
    rpassword::prompt_password(prompt)
        .map_err(|error| format!("no terminal is available ({error})"))
}
