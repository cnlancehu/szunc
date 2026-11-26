# Slint fmt
# Requires `slint-lsp` to be installed to PATH

$files = @(Get-ChildItem "ui" -Recurse -Filter "*.slint" -File |
    ForEach-Object { [IO.Path]::GetRelativePath((Get-Location).Path, $_.FullName) })

if ($files.Count -gt 0) {
    slint-lsp format -i @files
}
