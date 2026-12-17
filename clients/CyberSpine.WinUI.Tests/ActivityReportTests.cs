using System;
using System.Linq;

namespace CyberSpine.WinUI;

internal static class ActivityReportTests
{
    public static void Main()
    {
        Run(nameof(TimelineClipsRecordsAndLocatesTransitions), TimelineClipsRecordsAndLocatesTransitions);
        Run(nameof(PercentUsesTheWholeSelectedWindow), PercentUsesTheWholeSelectedWindow);
        Run(nameof(OtherAppsCanOpenMembersAndCorrespondingRecords), OtherAppsCanOpenMembersAndCorrespondingRecords);
        Run(nameof(EmptyAndUnassignedHaveDifferentEvidence), EmptyAndUnassignedHaveDifferentEvidence);
        Run(nameof(RecentWindowStaysInsideTheSelectedDay), RecentWindowStaysInsideTheSelectedDay);
    }

    private static void TimelineClipsRecordsAndLocatesTransitions()
    {
        var report = new ActivityReport(new(1000, 3000),
        [
            new("Editor.exe", 500, 1000),
            new(null, 1500, 200, "paused"),
            new("Browser.exe", 1900, 2000),
            new("Outside.exe", 3900, 1000),
        ]);

        Check(report.Segments.SequenceEqual([
            new("Editor.exe", 1000, 500),
            new(null, 1500, 200, "paused"),
            new("Browser.exe", 1900, 1100),
        ]), "Clip to the selected window and preserve the persisted reason.");
        Check(report.Window.Position(1500) == 0.25, "Position scales by elapsed wall-clock time.");
        Check(report.IndexAt(999) == -1 && report.IndexAt(1000) == 0, "Start boundary is inclusive.");
        Check(report.IndexAt(1499) == 0 && report.IndexAt(1500) == 1, "The next segment owns a transition.");
        Check(report.IndexAt(1700) == -1 && report.IndexAt(1900) == 2, "Unobserved time stays blank.");
        Check(report.IndexAt(2999) == 2 && report.IndexAt(3000) == -1, "End boundary is exclusive.");
    }

    private static void PercentUsesTheWholeSelectedWindow()
    {
        var report = new ActivityReport(new(0, 2000),
        [
            new("Editor.exe", 200, 200),
            new(null, 400, 100, "locked"),
            new("Browser.exe", 500, 100),
            new("Editor.exe", 600, 300),
            new(null, 900, 200, "write_failed"),
        ]);

        var editor = Find(report, ActivityKind.App, "Editor.exe");
        Check(editor.DurationMs == 500 && report.Percent(editor.DurationMs) == 25, "Same app sums multiple spans.");
        Check(report.Percent(Find(report, ActivityKind.Foreground).DurationMs) == 30, "Sum all foreground spans.");
        Check(report.Percent(Find(report, ActivityKind.Locked).DurationMs) == 5, "Locks have a separate share.");
        Check(report.Percent(Find(report, ActivityKind.Unassigned).DurationMs) == 10, "Known gaps have a separate share.");
        Check(report.RecordsFor(editor.Filter).Select(item => item.StartMs).SequenceEqual([200L, 600L]),
            "App detail has the exact rows used to compute the share.");
    }

    private static void OtherAppsCanOpenMembersAndCorrespondingRecords()
    {
        var report = new ActivityReport(new(0, 2000),
        [
            new("A.exe", 0, 310),
            new("B.exe", 310, 220),
            new("C.exe", 530, 200),
            new("D.exe", 730, 100),
            new("F.exe", 830, 50),
            new(null, 880, 10, "missing_evidence"),
            new("E.exe", 890, 100),
            new("G.exe", 990, 20),
            new("F.exe", 1010, 50),
        ]);

        var other = Find(report, ActivityKind.Other);
        Check(report.MainRows.Where(row => row.Filter.Kind == ActivityKind.App).Select(row => row.Name)
            .SequenceEqual(["A.exe", "B.exe", "C.exe", "D.exe", "E.exe"]), "Break equal durations by app name.");
        Check(other.DurationMs == 120 && report.Percent(other.DurationMs) == 6, "Other sums only apps beyond fifth.");
        Check(report.OtherApps.Select(app => app.Name).SequenceEqual(["F.exe", "G.exe"]), "Expose each member.");
        Check(report.OtherApps.Select(app => app.DurationMs).SequenceEqual([100UL, 20UL]), "Members have their own totals.");
        var otherSpans = report.RecordsFor(other.Filter);
        Check(otherSpans.Select(item => item.App).SequenceEqual(["F.exe", "G.exe", "F.exe"]),
            "Other detail shows member records in time order and excludes the gap.");
        Check(otherSpans.All(item => report.ColorOf(item) == ActivityReport.OtherColor), "Chart uses the same grouping.");
        var memberSpans = report.RecordsFor(report.OtherApps[0].Filter);
        Check(memberSpans.Select(item => item.StartMs).SequenceEqual([830L, 1010L]), "Member detail drills down to its rows.");
    }

    private static void EmptyAndUnassignedHaveDifferentEvidence()
    {
        var empty = new ActivityReport(new(0, 2000), []);
        Check(!empty.HasApps && empty.MainRows.Length == 0 && empty.Segments.Length == 0,
            "Empty data yields no manufactured totals or segments.");
        var paused = new HistorySegment(null, 50, 100, "paused");
        var unknown = new HistorySegment(null, 150, 150, "missing_evidence");
        var locked = new HistorySegment(null, 300, 100, "locked");
        var report = new ActivityReport(new(0, 2000), [paused, unknown, locked]);
        Check(!report.HasApps && report.OtherApps.Length == 0 &&
            report.MainRows.Select(row => row.Filter.Kind).SequenceEqual([ActivityKind.Locked, ActivityKind.Unassigned]),
            "Known gaps and locks remain readable even when there are no apps.");
        var unassigned = Find(report, ActivityKind.Unassigned);
        Check(unassigned.DurationMs == 250 && report.RecordsFor(unassigned.Filter).SequenceEqual([paused, unknown]),
            "Unassigned preserves known and unknown reasons, excluding locks.");
    }

    private static void RecentWindowStaysInsideTheSelectedDay()
    {
        const long hour = 3_600_000;
        const long day = 100 * hour;
        Check(ActivityWindow.ForDay(day, day + 8 * hour, false) == new ActivityWindow(day, day + 8 * hour),
            "The full day starts at midnight and ends at the snapshot cutoff.");
        Check(ActivityWindow.ForDay(day, day + 8 * hour, true) == new ActivityWindow(day + 5 * hour, day + 8 * hour),
            "The recent range ends at the snapshot cutoff.");
        Check(ActivityWindow.ForDay(day, day + hour, true) == new ActivityWindow(day, day + hour),
            "The recent range stays within today in the first hours after midnight.");
    }

    private static ActivityUsage Find(ActivityReport report, ActivityKind kind, string? app = null) =>
        report.MainRows.Single(row => row.Filter == new ActivityFilter(kind, app));

    private static void Run(string name, Action test)
    {
        test();
        Console.WriteLine($"PASS {name}");
    }

    private static void Check(bool condition, string description)
    {
        if (!condition)
            throw new InvalidOperationException(description);
    }
}
