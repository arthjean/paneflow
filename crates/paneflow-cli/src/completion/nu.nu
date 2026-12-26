let previous = $env.config.completions.external.completer?
$env.config.completions.external.completer = {|place|
    let words = if ($place | describe | str starts-with 'list') { $place } else { $place.command }
    if (($words | first | path basename) =~ '(?i)^paneflow(?:\.exe)?$') {
        ^paneflow __complete -- ...($words | skip 1) | lines | each {|candidate|
            if ($candidate =~ '^[a-zA-Z0-9_.:/=+-]+$') { $candidate } else { $candidate | to json --raw }
        }
    } else if $previous != null {
        do $previous $place
    } else {
        null
    }
}
