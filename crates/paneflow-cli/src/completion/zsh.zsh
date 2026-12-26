_paneflow_complete() {
    local -a candidates
    candidates=("${(@f)$(command paneflow __complete -- "${words[@]:1:$((CURRENT - 1))}")}")
    compadd -a candidates
}
compdef _paneflow_complete paneflow
