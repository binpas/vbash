# SPDX-License-Identifier: GPL-3.0-only
# First logon in the vbash test VM: SSH server with the host's key, PowerShell as the SSH shell,
# permanent auto-logon, no sleep, no forced update reboots. Writes C:\vbash-setup.done when finished.
$ErrorActionPreference = 'Continue'
Start-Transcript -Path C:\vbash-setup.log -Append

powercfg /change standby-timeout-ac 0
powercfg /change monitor-timeout-ac 0
powercfg /change hibernate-timeout-ac 0

# Keep the desktop logged in across reboots: GUI smoke tests run in this session.
$winlogon = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon'
Set-ItemProperty $winlogon AutoAdminLogon '1'
Set-ItemProperty $winlogon DefaultUserName 'vbash'
Set-ItemProperty $winlogon DefaultPassword 'vbash'
Remove-ItemProperty $winlogon AutoLogonCount -ErrorAction SilentlyContinue
New-Item 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\Personalization' -Force | Out-Null
Set-ItemProperty 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\Personalization' NoLockScreen 1 -Type DWord
New-Item 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU' -Force | Out-Null
Set-ItemProperty 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU' NoAutoRebootWithLoggedOnUsers 1 -Type DWord

# OpenSSH server: the Windows feature, or Microsoft's release from GitHub if Windows Update cannot deliver it.
$capability = Get-WindowsCapability -Online -Name 'OpenSSH.Server*' | Select-Object -First 1
if ($capability.State -ne 'Installed') { Add-WindowsCapability -Online -Name $capability.Name }
if (-not (Get-Service sshd -ErrorAction SilentlyContinue)) {
    $release = Invoke-RestMethod 'https://api.github.com/repos/PowerShell/Win32-OpenSSH/releases/latest'
    $msi = $release.assets | Where-Object name -like 'OpenSSH-Win64-*.msi' | Select-Object -First 1
    $file = Join-Path $env:TEMP $msi.name
    Invoke-WebRequest $msi.browser_download_url -OutFile $file
    Start-Process msiexec.exe -Wait -ArgumentList '/i', $file, '/qn'
}
Set-Service sshd -StartupType Automatic
Start-Service sshd
New-ItemProperty 'HKLM:\SOFTWARE\OpenSSH' DefaultShell -Value "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" -PropertyType String -Force | Out-Null
if (-not (Get-NetFirewallRule -Name 'OpenSSH-Server-In-TCP' -ErrorAction SilentlyContinue)) {
    New-NetFirewallRule -Name 'OpenSSH-Server-In-TCP' -DisplayName 'OpenSSH Server' -Direction Inbound -Protocol TCP -LocalPort 22 -Action Allow | Out-Null
}
# Windows creates the rule for private networks only, and the VM's network counts as public.
Set-NetFirewallRule -Name 'OpenSSH-Server-In-TCP' -Profile Any

# Administrators log in with keys from administrators_authorized_keys, which only SYSTEM and Administrators may read.
$keys = 'C:\ProgramData\ssh\administrators_authorized_keys'
Copy-Item (Join-Path $PSScriptRoot 'authorized_keys') $keys -Force
icacls.exe $keys /inheritance:r /grant 'Administrators:F' /grant 'SYSTEM:F' | Out-Null
Restart-Service sshd

New-Item C:\vbash-setup.done -ItemType File -Force | Out-Null
Stop-Transcript
