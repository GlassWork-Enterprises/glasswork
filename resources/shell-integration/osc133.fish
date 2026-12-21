# GlassWork OSC 133 shell integration for fish.
# Source from ~/.config/fish/config.fish to mark prompt, input, output, and command completion.

if not set -q GLASSWORK_OSC133_FISH
    set -g GLASSWORK_OSC133_FISH 1

    functions --copy fish_prompt __glasswork_original_fish_prompt

    function fish_prompt
        printf '\033]133;A\007'
        __glasswork_original_fish_prompt
        printf '\033]133;B\007'
    end

    function __glasswork_osc133_preexec --on-event fish_preexec
        printf '\033]133;C\007'
    end

    function __glasswork_osc133_postexec --on-event fish_postexec
        set -l command_status $status
        printf '\033]133;D;%s\007' "$command_status"
    end
end
