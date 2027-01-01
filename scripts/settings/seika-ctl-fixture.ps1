# Run with Windows PowerShell in a fresh temporary directory per trial.
param(
    [string]$OutputDir = (Join-Path $env:TEMP 'fc-seika-ctl-fixture'),
    [ValidateSet('waitboot','prodscan','boothttp')][string]$Stage = 'prodscan',
    [ValidateSet('Success','Exit8','HangAfterChild')][string]$Mode = 'Success'
)
$ErrorActionPreference = 'Stop'
$dir = (New-Item -ItemType Directory -Force -Path $OutputDir).FullName
$exe = Join-Path $dir 'SeikaCtl.exe'
if ((Test-Path $exe) -or (Test-Path (Join-Path $dir 'events.jsonl'))) {
    throw 'Use an empty fixture directory for each run.'
}
$source = @'
using System;
using System.Diagnostics;
using System.IO;
using System.Threading;

public static class Fixture {
    static void Record(string kind, string stage) {
        string line = "{\"event\":\"" + kind + "\",\"stage\":\"" + stage +
            "\",\"pid\":" + Process.GetCurrentProcess().Id + "}";
        File.AppendAllText(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "events.jsonl"),
            line + Environment.NewLine);
    }
    public static int Main(string[] args) {
        if (args.Length == 1 && args[0] == "child") {
            Record("child", "@STAGE@");
            Thread.Sleep(Timeout.Infinite);
        }
        string command = String.Join(" ", args);
        if (command != "waitboot 20" && command != "prodscan" && command != "boothttp") return 9;
        Record("start", args[0]);
        if (args[0] == "@STAGE@") {
            string mode = "@MODE@";
            if (mode == "Exit8") return 8;
            if (mode == "HangAfterChild") {
                Process.Start(new ProcessStartInfo(Process.GetCurrentProcess().MainModule.FileName,
                    "child") { UseShellExecute = false, CreateNoWindow = true });
                Thread.Sleep(Timeout.Infinite);
            }
        }
        return 0;
    }
}
'@
Add-Type -TypeDefinition ($source.Replace('@STAGE@', $Stage.ToLowerInvariant()).Replace('@MODE@', $Mode)) -OutputAssembly $exe -OutputType ConsoleApplication
Write-Output $exe
