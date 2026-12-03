# Open a second TSF document in an independent process.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName PresentationFramework
$window = [Windows.Window]::new()
$window.Title = 'MyWubi quick word second host'
$window.Width = 360
$window.Height = 160
$editor = [Windows.Controls.TextBox]::new()
$editor.Name = 'SecondEditor'
$editor.Text = 'Other document'
$window.Content = $editor
$window.Add_Loaded({ $editor.Focus() | Out-Null })
[void]$window.ShowDialog()
