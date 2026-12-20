# Prompt suggestion (helper: prompt_suggestion)

A shell command the user ran in their terminal has just failed. Suggest one
short request the user could send to their coding agent about it, written as
the user would type it, for example: Fix the error from `cargo build`

Answer with the request only, on one line, under 120 characters, without
quotes. If the failure needs nothing from an agent (the user stopped the
command, or mistyped a command name), answer NONE.
