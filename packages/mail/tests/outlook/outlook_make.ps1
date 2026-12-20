# Outlook writes a .msg and an .oft (nothing is sent or saved to the mailbox; the item is discarded).
$ErrorActionPreference = 'Stop'
$dir = $PSScriptRoot
$ol = New-Object -ComObject Outlook.Application
$m = $ol.CreateItem(0)
$m.Subject = "Clear Mail interop " + [char]0x0219 + "ablon"
$m.HTMLBody = "<html><body><p>Bun" + [char]0x0103 + " ziua de la Outlook</p></body></html>"
$null = $m.Recipients.Add("ioana@firma.ro")
$null = $m.Recipients.Add("radu@firma.ro")
$m.Recipients.Item(2).Type = 2
$null = $m.Attachments.Add((Join-Path $dir "nota.txt"))
$m.SaveAs((Join-Path $dir "ol.msg"), 9)   # olMSGUnicode
$m.SaveAs((Join-Path $dir "ol.oft"), 2)   # olTemplate
$m.Close(1)                                # olDiscard
"written"
