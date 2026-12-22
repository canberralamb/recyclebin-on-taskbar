param(
    [Parameter(Mandatory = $true)][string]$Label,
    [string]$OutDir = (Join-Path $PSScriptRoot '..\evidence')
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
Add-Type -MemberDefinition @'
[DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string cls, string title);
[DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
public struct RECT { public int Left, Top, Right, Bottom; }
'@ -Name Native -Namespace F3

New-Item -ItemType Directory -Force $OutDir | Out-Null
$trayHwnd = [F3.Native]::FindWindow('Shell_TrayWnd', $null)
$rect = New-Object F3.Native+RECT
[F3.Native]::GetWindowRect($trayHwnd, [ref]$rect) | Out-Null
$ae = [System.Windows.Automation.AutomationElement]::FromHandle($trayHwnd)
$all = $ae.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)
$items = @()
for ($i = 0; $i -lt $all.Count; $i++) {
    $e = $all.Item($i)
    $r = $e.Current.BoundingRectangle
    if ($r.Width -gt 0 -and $r.Height -gt 0) {
        $items += [ordered]@{
            index = $i
            type = $e.Current.ControlType.ProgrammaticName
            name = $e.Current.Name
            x = [int]$r.X; y = [int]$r.Y; w = [int]$r.Width; h = [int]$r.Height
        }
    }
}
$screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$bmp = New-Object System.Drawing.Bitmap $screen.Width, $screen.Height
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($screen.Location, [System.Drawing.Point]::Empty, $screen.Size)
$bmp.Save((Join-Path $OutDir "$Label.png"), [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose(); $bmp.Dispose()
$doc = [ordered]@{
    label = $Label
    timestamp = (Get-Date).ToString('o')
    taskbar = [ordered]@{ left = $rect.Left; top = $rect.Top; right = $rect.Right; bottom = $rect.Bottom }
    elements = $items
}
$doc | ConvertTo-Json -Depth 6 | Set-Content -Encoding UTF8 (Join-Path $OutDir "$Label.json")
$key = $items | Where-Object { $_.name -match '^(时钟|通知|显示桌面|显示隐藏的图标|开始|任务视图)' }
$key | ForEach-Object { '{0,-24} x={1} y={2} w={3} h={4}' -f ($_.name -replace "`r?`n",' '),$_.x,$_.y,$_.w,$_.h }
