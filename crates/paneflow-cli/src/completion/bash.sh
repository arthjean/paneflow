_paneflow_complete() {
    local candidate quote=''
    local -a words
    words=("${COMP_WORDS[@]:1:$COMP_CWORD}")
    if [ "${#words[@]}" -lt "$COMP_CWORD" ]; then
        words+=("")
    fi
    if [ "${#words[@]}" -gt 0 ]; then
        case "${words[${#words[@]}-1]}" in
            \'*) quote="'" ;;
            \"*) quote='"' ;;
        esac
    fi
    COMPREPLY=()
    while IFS= read -r candidate; do
        case "$quote" in
            "'") candidate=${candidate//\'/\'\\\'\'}; candidate+="'" ;;
            '"')
                candidate=${candidate//\\/\\\\}
                candidate=${candidate//\"/\\\"}
                candidate=${candidate//\$/\\\$}
                candidate=${candidate//\`/\\\`}
                candidate=${candidate//\!/\"\'\!\'\"}
                candidate+='"'
                ;;
            *) printf -v candidate '%q' "$candidate" ;;
        esac
        COMPREPLY+=("$candidate")
    done < <(command paneflow __complete -- "${words[@]}")
}
complete -F _paneflow_complete paneflow
