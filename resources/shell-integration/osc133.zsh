# GlassWork OSC 133 shell integration for zsh.
# Source from ~/.zshrc to mark prompt, input, output, and command completion.

if [[ -z "${GLASSWORK_OSC133_ZSH:-}" ]]; then
  export GLASSWORK_OSC133_ZSH=1

  autoload -Uz add-zsh-hook

  _glasswork_osc133_preexec() {
    printf '\033]133;C\007'
  }

  _glasswork_osc133_precmd() {
    local status=$?
    printf '\033]133;D;%s\007' "$status"
  }

  PROMPT=$'%{\033]133;A\007%}'"${PROMPT:-%m%# }"$'%{\033]133;B\007%}'

  add-zsh-hook preexec _glasswork_osc133_preexec
  add-zsh-hook precmd _glasswork_osc133_precmd
fi
