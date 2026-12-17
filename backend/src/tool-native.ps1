$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = New-Object Text.UTF8Encoding($false)
[Console]::OutputEncoding = New-Object Text.UTF8Encoding($false)
$OutputEncoding = [Console]::OutputEncoding
try {
  $request = [Console]::In.ReadToEnd() | ConvertFrom-Json
  Add-Type -AssemblyName System.Drawing
  Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class VelumNative {
  public delegate bool Callback(IntPtr h, IntPtr p);
  [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
  [StructLayout(LayoutKind.Sequential)] public struct Key { public ushort Vk, Scan; public uint Flags, Time; public IntPtr Extra; }
  [StructLayout(LayoutKind.Sequential)] public struct Mouse { public int X,Y; public uint Data,Flags,Time; public IntPtr Extra; }
  [StructLayout(LayoutKind.Explicit)] public struct Payload { [FieldOffset(0)] public Key Key; [FieldOffset(0)] public Mouse Mouse; }
  [StructLayout(LayoutKind.Sequential)] public struct Input { public uint Type; public Payload Payload; }
  [DllImport("user32.dll")] public static extern bool EnumWindows(Callback cb, IntPtr p);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr h);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out Rect r);
  [DllImport("user32.dll",CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h,StringBuilder s,int n);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint processId);
  [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
  [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint from, uint to, bool attach);
  [DllImport("user32.dll")] public static extern bool BringWindowToTop(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x,int y);
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr context);
  [DllImport("user32.dll")] public static extern uint SendInput(uint n,Input[] i,int size);
  public static string Title(IntPtr h) { var s=new StringBuilder(256);GetWindowText(h,s,256);return s.ToString(); }
  public static IntPtr[] Windows() { var list=new List<IntPtr>();EnumWindows((h,p)=>{if(IsWindowVisible(h)&&!IsIconic(h)&&Title(h).Length>0)list.Add(h);return true;},IntPtr.Zero);return list.ToArray(); }
  public static bool KeyPress(ushort key) { var a=new Input[2];for(int i=0;i<2;i++){a[i].Type=1;a[i].Payload.Key.Vk=key;a[i].Payload.Key.Flags=(uint)(i*2);}return SendInput(2,a,Marshal.SizeOf(typeof(Input)))==2; }
  public static bool Text(string s) { foreach(char c in s){var a=new Input[2];for(int i=0;i<2;i++){a[i].Type=1;a[i].Payload.Key.Scan=c;a[i].Payload.Key.Flags=(uint)(4+i*2);}if(SendInput(2,a,Marshal.SizeOf(typeof(Input)))!=2)return false;}return true; }
  public static bool Click() { var a=new Input[2];a[0].Payload.Mouse.Flags=2;a[1].Payload.Mouse.Flags=4;return SendInput(2,a,Marshal.SizeOf(typeof(Input)))==2; }
  public static bool Chord(ushort key, ushort[] modifiers) {
    var held=new List<ushort>(); bool ok=true;
    try { foreach(var modifier in modifiers) { var a=new Input[1];a[0].Type=1;a[0].Payload.Key.Vk=modifier;held.Add(modifier);if(SendInput(1,a,Marshal.SizeOf(typeof(Input)))!=1){ok=false;break;} } if(ok)ok=KeyPress(key); }
    finally { held.Reverse();foreach(var modifier in held){var a=new Input[1];a[0].Type=1;a[0].Payload.Key.Vk=modifier;a[0].Payload.Key.Flags=2;if(SendInput(1,a,Marshal.SizeOf(typeof(Input)))!=1)ok=false;} }
    return ok;
  }
  public static bool Scroll(int delta) { var a=new Input[1];a[0].Payload.Mouse.Flags=0x0800;a[0].Payload.Mouse.Data=unchecked((uint)delta);return SendInput(1,a,Marshal.SizeOf(typeof(Input)))==1; }
  public static string ProcessName(IntPtr h) { uint id;GetWindowThreadProcessId(h,out id);try{return System.Diagnostics.Process.GetProcessById((int)id).ProcessName;}catch{return "";} }
  public static void Focus(IntPtr h) {
    SetForegroundWindow(h); if(GetForegroundWindow()==h)return;
    uint process;uint foreground=GetWindowThreadProcessId(GetForegroundWindow(),out process);uint current=GetCurrentThreadId();
    bool attached=foreground!=0&&foreground!=current&&AttachThreadInput(current,foreground,true);
    try { BringWindowToTop(h);SetForegroundWindow(h); }
    finally { if(attached)AttachThreadInput(current,foreground,false); }
  }
}
'@
  [void][VelumNative]::SetProcessDpiAwarenessContext([IntPtr](-4))
  $argsData = $request.args
  if ($request.tool -eq 'native_windows') {
    $items = @([VelumNative]::Windows() | Select-Object -First 80 | ForEach-Object {
      $rect = New-Object VelumNative+Rect
      if ([VelumNative]::GetWindowRect($_, [ref]$rect)) { @{ window_id=$_.ToInt64().ToString();title=[VelumNative]::Title($_);process=[VelumNative]::ProcessName($_);foreground=($_ -eq [VelumNative]::GetForegroundWindow());width=$rect.Right-$rect.Left;height=$rect.Bottom-$rect.Top } }
    })
    @{ windows=$items } | ConvertTo-Json -Depth 6 -Compress
    exit 0
  }
  $windowValue = 0L
  if (-not [long]::TryParse([string]$argsData.window_id, [ref]$windowValue) -or $windowValue -le 0) { throw 'Invalid window ID' }
  $window = [IntPtr]$windowValue
  if (-not [VelumNative]::IsWindowVisible($window) -or [VelumNative]::IsIconic($window)) { throw 'Window is unavailable or minimized' }
  $rect = New-Object VelumNative+Rect
  if (-not [VelumNative]::GetWindowRect($window, [ref]$rect)) { throw 'Window bounds unavailable' }
  $width=$rect.Right-$rect.Left; $height=$rect.Bottom-$rect.Top
  if ($width -le 0 -or $height -le 0 -or $width -gt 4096 -or $height -gt 4096) { throw 'Window dimensions unavailable or exceed capture limit' }
  if ($request.tool -eq 'native_screenshot') {
    $bitmap = New-Object Drawing.Bitmap($width,$height)
    $graphics = [Drawing.Graphics]::FromImage($bitmap)
    $stream = New-Object IO.MemoryStream
    try {
      $graphics.CopyFromScreen($rect.Left,$rect.Top,0,0,$bitmap.Size)
      $bitmap.Save($stream,[Drawing.Imaging.ImageFormat]::Png)
      if ($stream.Length -gt 6MB) { throw 'Screenshot exceeds 6 MiB' }
      @{ image_base64=[Convert]::ToBase64String($stream.ToArray()) } | ConvertTo-Json -Compress
    } finally { $graphics.Dispose();$bitmap.Dispose();$stream.Dispose() }
    exit 0
  }
  if ($request.tool -ne 'native_input') { throw 'Unsupported desktop operation' }
  if ([VelumNative]::GetForegroundWindow() -ne $window) {
    [VelumNative]::Focus($window)
    Start-Sleep -Milliseconds 120
    if ([VelumNative]::GetForegroundWindow() -ne $window) { throw 'Windows did not allow focus. Select the window manually and retry.' }
  }
  # Focusing can move/resize a window. Use its current physical pixel rectangle.
  if (-not [VelumNative]::GetWindowRect($window, [ref]$rect)) { throw 'Window bounds unavailable' }
  $width=$rect.Right-$rect.Left; $height=$rect.Bottom-$rect.Top
  function Invoke-NativeStep($step) {
    $ok=$false
    switch ([string]$step.action) {
      'focus' { $ok=$true }
      'wait' {
        $ms = if ($null -ne $step.wait_ms) { [Math]::Min([Math]::Max([int]$step.wait_ms, 20), 4000) } else { 200 }
        Start-Sleep -Milliseconds $ms
        $ok=$true
      }
      'click' {
        if ($null -eq $step.x -or $null -eq $step.y -or $step.x -lt 0 -or $step.y -lt 0 -or $step.x -ge $width -or $step.y -ge $height) { throw 'Click coordinates leave the selected window' }
        if (-not [VelumNative]::SetCursorPos($rect.Left+$step.x,$rect.Top+$step.y)) { throw 'Cursor movement failed' }
        $ok=[VelumNative]::Click()
      }
      'type' { if ($null -eq $step.text -or $step.text.Length -gt 4000) { throw 'Text input exceeds 4000 characters' };$ok=[VelumNative]::Text([string]$step.text) }
      'press' {
        $keys=@{ Enter=13;Tab=9;Escape=27;Backspace=8;ArrowDown=40;ArrowUp=38;ArrowLeft=37;ArrowRight=39;Home=36;End=35;PageUp=33;PageDown=34;Delete=46;Space=32;F5=116;F6=117 }
        $key=[string]$step.key
        if ($keys.ContainsKey($key)) { $code=$keys[$key] }
        elseif ($key -cmatch '^[A-Z0-9]$') { $code=[int][char]$key }
        else { throw 'Unsupported key' }
        $modifierKeys=@{ Control=17;Shift=16;Alt=18 }
        $modifiers=@($step.modifiers | Where-Object { $null -ne $_ })
        if ($modifiers.Count -gt 3 -or @($modifiers | Select-Object -Unique).Count -ne $modifiers.Count) { throw 'Invalid modifiers' }
        $codes=@(foreach ($modifier in $modifiers) { if (-not $modifierKeys.ContainsKey([string]$modifier)) { throw 'Unsupported modifier' }; $modifierKeys[[string]$modifier] })
        $ok=[VelumNative]::Chord($code,[uint16[]]$codes)
      }
      'scroll' {
        if ($null -eq $step.x -or $null -eq $step.y -or $step.x -lt 0 -or $step.y -lt 0 -or $step.x -ge $width -or $step.y -ge $height) { throw 'Scroll coordinates leave the selected window' }
        if ($null -eq $step.delta -or $step.delta -eq 0 -or [Math]::Abs([double]$step.delta) -gt 1200) { throw 'Scroll delta must be between -1200 and 1200 and nonzero' }
        if (-not [VelumNative]::SetCursorPos($rect.Left+$step.x,$rect.Top+$step.y)) { throw 'Cursor movement failed' }
        $ok=[VelumNative]::Scroll([int]$step.delta)
      }
      default { throw 'Unsupported input operation' }
    }
    if (-not $ok) { throw 'Windows rejected native input (possibly an elevated or protected window)' }
  }
  $completed = 0
  if ($argsData.action -eq 'batch') {
    $steps = @($argsData.steps)
    if ($steps.Count -lt 1 -or $steps.Count -gt 20) { throw 'Supply 1 to 20 steps for batch' }
    foreach ($step in $steps) {
      Invoke-NativeStep $step
      $completed++
      Start-Sleep -Milliseconds 40
    }
  } else {
    Invoke-NativeStep $argsData
    $completed = 1
  }
  @{ performed=$true; completed=$completed; window_id=$windowValue.ToString() } | ConvertTo-Json -Compress
} catch {
  # Do not return raw PowerShell errors, command text or filesystem paths.
  $safeErrors=@('Invalid window ID','Window is unavailable or minimized','Window bounds unavailable','Window dimensions unavailable or exceed capture limit','Screenshot exceeds 6 MiB','Unsupported desktop operation','Windows did not allow focus. Select the window manually and retry.','Click coordinates leave the selected window','Cursor movement failed','Text input exceeds 4000 characters','Unsupported key','Invalid modifiers','Unsupported modifier','Scroll coordinates leave the selected window','Scroll delta must be between -1200 and 1200 and nonzero','Unsupported input operation','Windows rejected native input (possibly an elevated or protected window)','Supply 1 to 20 steps for batch')
  $message='Native operation failed or was blocked. Check the window ID, coordinates, focus and Windows application policy.'
  if ($safeErrors -ccontains $_.Exception.Message) { $message=$_.Exception.Message }
  @{ error=$message } | ConvertTo-Json -Compress
}
