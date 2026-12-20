# Outlook opens Clear Mail's .oft (not displayed, then discarded) and reports what it sees.
$ErrorActionPreference = 'Stop'
$dir = $PSScriptRoot
$ol = New-Object -ComObject Outlook.Application
$m = $ol.CreateItemFromTemplate((Join-Path $dir "rk.oft"))
$rec = @()
foreach ($r in $m.Recipients) { $rec += "$($r.Address)/$($r.Type)" }
$att = @()
foreach ($a in $m.Attachments) { $att += "$($a.FileName)/$($a.Size)" }
"subject=" + $m.Subject
"recipients=" + ($rec -join ", ")
"attachments=" + ($att -join ", ")
"html_has_text=" + ($m.HTMLBody -like "*Clear Mail*")
"body=" + $m.Body.Trim()
$m.Close(1)
