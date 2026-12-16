# Opt-in desktop regression fixture. Only controls these two disposable windows.
param([Parameter(Mandatory=$true)][string]$ReadyFile)
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$target = New-Object Windows.Forms.Form
$target.Text = 'Velum background agent fixture'
$target.Size = New-Object Drawing.Size(600,400)
$target.StartPosition = 'Manual'
$target.Location = New-Object Drawing.Point(40,80)
$field = New-Object Windows.Forms.TextBox
$field.Name='AgentText';$field.AccessibleName='Agent text';$field.Location=New-Object Drawing.Point(30,40);$field.Width=220
$check = New-Object Windows.Forms.CheckBox
$check.Name='AgentCheck';$check.Text='Agent checkbox';$check.Location=New-Object Drawing.Point(30,80);$check.Width=220
$result = New-Object Windows.Forms.Label
$result.Name='AgentResult';$result.Text='Not invoked';$result.Location=New-Object Drawing.Point(30,160);$result.Width=350
$button = New-Object Windows.Forms.Button
$button.Name='AgentButton';$button.Text='Apply locally';$button.Location=New-Object Drawing.Point(30,120);$button.Width=150
$button.Add_Click({$result.Text='Applied: '+$field.Text+' / '+$check.Checked})
$target.Controls.AddRange(@($field,$check,$button,$result))
$user = New-Object Windows.Forms.Form
$user.Text='Velum user focus fixture'
$user.StartPosition='Manual';$user.Location=New-Object Drawing.Point(700,80);$user.Size=New-Object Drawing.Size(400,250)
$userField = New-Object Windows.Forms.TextBox
$userField.Name='UserText';$userField.Text='User typing stays here';$userField.Location=New-Object Drawing.Point(30,40);$userField.Width=280
$user.Controls.Add($userField)
$target.Show()
$user.Add_Shown({
  $userField.Focus()
  @{target=$target.Handle.ToInt64().ToString();user=$user.Handle.ToInt64().ToString()} | ConvertTo-Json | Set-Content -LiteralPath $ReadyFile -Encoding UTF8
})
$user.Add_FormClosed({$target.Close()})
[Windows.Forms.Application]::Run($user)
