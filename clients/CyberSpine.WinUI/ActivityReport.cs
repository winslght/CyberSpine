using System;
using System.Collections.Generic;
using System.Linq;

namespace CyberSpine.WinUI;

internal sealed record HistorySegment(string? App, long StartMs, ulong DurationMs, string? GapReason = null)
{
    public long EndMs => StartMs + (long)DurationMs;
}

internal readonly record struct ActivityWindow(long StartMs, long EndMs)
{
    public ulong DurationMs => (ulong)(EndMs - StartMs);

    public static ActivityWindow ForDay(long dayStartMs, long asOfMs, bool recent) =>
        new(recent ? Math.Max(dayStartMs, asOfMs - 3 * 60 * 60 * 1000) : dayStartMs, asOfMs);

    public double Position(long atMs) => (double)(atMs - StartMs) / DurationMs;
}

internal enum ActivityKind { All, Foreground, App, Other, Locked, Unassigned }

internal readonly record struct ActivityFilter(ActivityKind Kind, string? App = null);
internal sealed record ActivityUsage(ActivityFilter Filter, string Name, ulong DurationMs, int? Color = null);

internal sealed class ActivityReport
{
    public const int TopAppCount = 5;
    public const int OtherColor = TopAppCount;
    public const int LockedColor = OtherColor + 1;
    public const int UnassignedColor = LockedColor + 1;

    private readonly Dictionary<string, int> topColors;
    public ActivityWindow Window { get; }
    public HistorySegment[] Segments { get; }
    public ActivityUsage[] MainRows { get; }
    public ActivityUsage[] OtherApps { get; }
    public bool HasApps { get; }

    public ActivityReport(ActivityWindow window, IEnumerable<HistorySegment> records)
    {
        Window = window;
        var segments = new List<HistorySegment>();
        var totals = new Dictionary<string, ulong>(StringComparer.Ordinal);
        ulong foreground = 0, locked = 0, unassigned = 0;
        foreach (var record in records)
        {
            var start = Math.Max(record.StartMs, window.StartMs);
            var end = Math.Min(record.EndMs, window.EndMs);
            if (start >= end)
                continue;
            var duration = (ulong)(end - start);
            segments.Add(record with { StartMs = start, DurationMs = duration });
            if (record.App is string app)
            {
                foreground += duration;
                totals[app] = totals.GetValueOrDefault(app) + duration;
            }
            else if (record.GapReason == "locked")
                locked += duration;
            else
                unassigned += duration;
        }
        Segments = segments.ToArray();
        HasApps = foreground > 0;

        var apps = totals.OrderByDescending(item => item.Value).ThenBy(item => item.Key, StringComparer.Ordinal)
            .Select(item => new ActivityUsage(new(ActivityKind.App, item.Key), item.Key, item.Value)).ToArray();
        var top = apps.Take(TopAppCount).Select((app, index) => app with { Color = index }).ToArray();
        topColors = top.ToDictionary(app => app.Name, app => app.Color!.Value, StringComparer.Ordinal);
        OtherApps = apps.Skip(TopAppCount).ToArray();

        var rows = new List<ActivityUsage>();
        if (HasApps)
            rows.Add(new(new(ActivityKind.Foreground), "前台应用合计", foreground));
        rows.AddRange(top);
        if (OtherApps.Length > 0)
        {
            var duration = OtherApps.Aggregate(0UL, (sum, app) => sum + app.DurationMs);
            rows.Add(new(new(ActivityKind.Other), "其他应用", duration, OtherColor));
        }
        if (locked > 0)
            rows.Add(new(new(ActivityKind.Locked), "电脑锁屏", locked, LockedColor));
        if (unassigned > 0)
            rows.Add(new(new(ActivityKind.Unassigned), "未归类时段", unassigned, UnassignedColor));
        MainRows = rows.ToArray();
    }

    public double Percent(ulong durationMs) => 100.0 * durationMs / Window.DurationMs;

    public int ColorOf(HistorySegment segment) => segment.App is string app
        ? topColors.GetValueOrDefault(app, OtherColor)
        : segment.GapReason == "locked" ? LockedColor : UnassignedColor;

    public HistorySegment[] RecordsFor(ActivityFilter filter) => filter.Kind switch
    {
        ActivityKind.All => Segments,
        ActivityKind.Foreground => Segments.Where(item => item.App is not null).ToArray(),
        ActivityKind.App => Segments.Where(item => string.Equals(item.App, filter.App, StringComparison.Ordinal)).ToArray(),
        ActivityKind.Other => Segments.Where(item => item.App is string app && !topColors.ContainsKey(app)).ToArray(),
        ActivityKind.Locked => Segments.Where(item => item.GapReason == "locked").ToArray(),
        ActivityKind.Unassigned => Segments.Where(item => item.App is null && item.GapReason != "locked").ToArray(),
        _ => throw new ArgumentOutOfRangeException(nameof(filter)),
    };

    public int IndexAt(long atMs)
    {
        var low = 0;
        var high = Segments.Length;
        while (low < high)
        {
            var middle = low + (high - low) / 2;
            if (Segments[middle].EndMs <= atMs)
                low = middle + 1;
            else
                high = middle;
        }
        return low < Segments.Length && Segments[low].StartMs <= atMs ? low : -1;
    }
}
