function __paneflow_complete
    set -l words (commandline -opc)
    set -e words[1]
    set -l prefix (commandline -ct)
    command paneflow __complete -- $words "$prefix"
end
complete -c paneflow -f -a '(__paneflow_complete)'
