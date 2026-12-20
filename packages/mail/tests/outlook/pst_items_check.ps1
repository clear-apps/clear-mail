# Open a Clear Mail-exported .pst in Outlook (attached, then detached again) and report the calendar,
# contacts and tasks Outlook sees. Nothing is sent; the user's own mailbox isn't touched.
# Stores are visited by index with error handling: an account whose server is unreachable must
# not stop the script before it detaches the file.
# Usage: powershell -File pst_items_check.ps1 -Pst <path to .pst>
param([string]$Pst)
$ol = New-Object -ComObject Outlook.Application
$ns = $ol.GetNamespace("MAPI")
# A file Outlook can't open stays in the profile and Outlook keeps asking for it: stop instead.
try { $ns.AddStoreEx($Pst, 2) } catch { "cannot attach: " + $_.Exception.Message; exit 1 }
"attached"
$n = $ns.Stores.Count
for ($i = 1; $i -le $n; $i++) {
  try {
    $s = $ns.Stores.Item($i)
    if ($s.FilePath -eq $Pst) {
      $root = $s.GetRootFolder()
      foreach ($f in $root.Folders) {
        "  " + $f.Name + " [" + $f.DefaultMessageClass + "] items=" + $f.Items.Count
        foreach ($it in $f.Items) {
          switch -Wildcard ($it.MessageClass) {
            "IPM.Contact*" { "    contact: " + $it.FullName + " | " + $it.Email1Address + " | " + $it.Email2Address + " | " + $it.CompanyName + " | " + $it.MobileTelephoneNumber + " | bday " + $it.Birthday }
            "IPM.Appointment*" { "    appt: " + $it.Subject + " | " + $it.Start.ToString("yyyy-MM-dd HH:mm") + " -> " + $it.End.ToString("yyyy-MM-dd HH:mm") + " | allday=" + $it.AllDayEvent + " | " + $it.Location + " | busy=" + $it.BusyStatus + " | reminder=" + $it.ReminderSet + "/" + $it.ReminderMinutesBeforeStart + " | rcpt=" + $it.Recipients.Count 
              if ($it.IsRecurring) {
                $p = $it.GetRecurrencePattern()
                "      series: type=" + $p.RecurrenceType + " interval=" + $p.Interval + " mask=" + $p.DayOfWeekMask + " nth=" + $p.Instance + " day=" + $p.DayOfMonth + " | " + $p.PatternStartDate.ToString("yyyy-MM-dd") + " .. " + $(if ($p.NoEndDate) { "no end" } else { $p.PatternEndDate.ToString("yyyy-MM-dd") + " (" + $p.Occurrences + ")" }) + " | " + $p.StartTime.ToString("HH:mm") + "-" + $p.EndTime.ToString("HH:mm") + " | tz=" + $it.StartTimeZone.ID
                $items = $f.Items; $items.Sort("[Start]"); $items.IncludeRecurrences = $true
                $r = $items.Restrict("[Start] >= '" + (Get-Date "2026-11-01").ToString("g") + "' AND [Start] < '" + (Get-Date "2027-03-01").ToString("g") + "'")
                foreach ($o in $r) { if ($o.Subject -eq $it.Subject) { "      - " + $o.Start.ToString("yyyy-MM-dd ddd HH:mm") + " -> " + $o.End.ToString("yyyy-MM-dd HH:mm") } }
              }
            }
            "IPM.Task*" { "    task: " + $it.Subject + " | due " + $it.DueDate.ToString("yyyy-MM-dd") + " | complete=" + $it.Complete + " | status=" + $it.Status + " | importance=" + $it.Importance }
          }
        }
      }
      $ns.RemoveStore($root)
      "detached"
    }
  } catch { "store ${i}: " + $_.Exception.Message }
}
