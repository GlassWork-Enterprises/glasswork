# GlassWork OSC 133 shell integration for bash.
# Source from ~/.bashrc to mark prompt, input, output, and command completion.

if [[ -z "${GLASSWORK_OSC133_BASH:-}" ]]; then
  export GLASSWORK_OSC133_BASH=1

  __glasswork_osc133_prompt() {
    local status=$?
    printf '\033]133;D;%s\007' "$status"
  }

  __glasswork_osc133_preexec() {
    trap - DEBUG
    printf '\033]133;C\007'
    trap __glasswork_osc133_preexec DEBUG
  }

  trap __glasswork_osc133_preexec DEBUG
  PS1='\[\033]133;A\007\]'"${PS1:-\\s-\\v\\$ }"'\[\033]133;B\007\]'
  PROMPT_COMMAND="__glasswork_osc133_prompt${PROMPT_COMMAND:+;$PROMPT_COMMAND}"
fi
