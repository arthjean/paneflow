Register-ArgumentCompleter -Native -CommandName paneflow, paneflow.exe -ScriptBlock {
    param($wordToComplete, $commandAst, $cursorPosition)
    $words = @(
        foreach ($word in ($commandAst.CommandElements | Select-Object -Skip 1)) {
            if ($word.Extent.EndOffset -le ($cursorPosition - $wordToComplete.Length)) {
                if ($word -is [System.Management.Automation.Language.StringConstantExpressionAst]) {
                    $word.Value
                } else {
                    $word.Extent.Text
                }
            }
        }
    )
    $prefix = $wordToComplete -replace '^["'']|["'']$', ''
    & paneflow __complete -- @words $prefix | ForEach-Object {
        $candidate = $_
        $insert = if ($candidate -match '^[\p{L}\p{N}_.:/=+-]+$') {
            $candidate
        } else {
            "'" + $candidate.Replace("'", "''") + "'"
        }
        [System.Management.Automation.CompletionResult]::new($insert, $candidate, 'ParameterValue', $candidate)
    }
}
