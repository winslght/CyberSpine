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

internal enum ActivityKind { All, Foreground, App, Other, Gap }

internal readonly record struct ActivityFilter(ActivityKind Kind, string? App = null, string? Reason = null);
internal sealed record ActivityUsage(ActivityFilter Filter, string Name, ulong DurationMs, int? Color = null);

internal sealed class ActivityReport
{
    public const int TopAppCount = 5;
    public const int OtherColor = TopAppCount;
    public const int LockedColor = OtherColor + 1;
    private const int OffColor = LockedColor + 1;
    private const int NotSavedColor = OffColor + 1;
    private const int ErrorColor = NotSavedColor + 1;
    private const int UnknownColor = ErrorColor + 1;

    private static readonly (string Reason, string Text, int Color)[] Gaps =
    [
        ("locked", "电脑锁屏", LockedColor),
        ("idle", "电脑有一段时间没收到操作", OffColor),
        ("paused", "CyberSpine 暂停了记录", OffColor),
        ("foreground_disabled", "前台应用记录关着", OffColor),
        ("resident_stopped", "这段时间 CyberSpine 没在运行", OffColor),
        ("short_app", "应用停留太短，这段没保存", NotSavedColor),
        ("write_failed", "这段记录保存失败，数据已丢失", NotSavedColor),
        ("write_pending", "这段记录暂时存不进去，正在等补存", ErrorColor),
        ("foreground_unavailable", "没读到哪个应用在前台", ErrorColor),
        ("session_unavailable", "没读到电脑是否锁屏", ErrorColor),
        ("poll_failed", "后台读取活动时出了错", ErrorColor),
        ("sampling_interrupted", "记录中断了，原因无法判断", UnknownColor),
        ("missing_evidence", "这段没有记录，原因无法判断", UnknownColor),
    ];

    private static (string Reason, string Text, int Color) Gap(string? reason)
    {
        foreach (var gap in Gaps)
            if (gap.Reason == reason)
                return gap;
        return Gaps[^1];
    }

    public static string GapText(string? reason) => Gap(reason).Text;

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
        var gapTotals = new Dictionary<string, ulong>(StringComparer.Ordinal);
        ulong foreground = 0;
        var previousEnd = window.StartMs;

        void AddGap(long start, long end, string? reason)
        {
            var gap = Gap(reason).Reason;
            var duration = (ulong)(end - start);
            segments.Add(new(null, start, duration, gap));
            gapTotals[gap] = gapTotals.GetValueOrDefault(gap) + duration;
        }

        foreach (var record in records)
        {
            var start = Math.Max(record.StartMs, window.StartMs);
            var end = Math.Min(record.EndMs, window.EndMs);
            if (start >= end)
                continue;
            // Older backends can return only saved spans, leaving holes between them.
            if (previousEnd < start)
                AddGap(previousEnd, start, null);
            previousEnd = end;
            if (record.App is string app)
            {
                var duration = (ulong)(end - start);
                segments.Add(record with { StartMs = start, DurationMs = duration });
                foreground += duration;
                totals[app] = totals.GetValueOrDefault(app) + duration;
            }
            else
                AddGap(start, end, record.GapReason);
        }
        if (previousEnd < window.EndMs)
            AddGap(previousEnd, window.EndMs, null);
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
        foreach (var (reason, text, color) in Gaps)
            if (gapTotals.TryGetValue(reason, out var duration))
                rows.Add(new(new(ActivityKind.Gap, Reason: reason), text, duration, color));
        MainRows = rows.ToArray();
    }

    public double Percent(ulong durationMs) => 100.0 * durationMs / Window.DurationMs;

    public int ColorOf(HistorySegment segment) => segment.App is string app
        ? topColors.GetValueOrDefault(app, OtherColor)
        : Gap(segment.GapReason).Color;

    public HistorySegment[] RecordsFor(ActivityFilter filter) => filter.Kind switch
    {
        ActivityKind.All => Segments,
        ActivityKind.Foreground => Segments.Where(item => item.App is not null).ToArray(),
        ActivityKind.App => Segments.Where(item => string.Equals(item.App, filter.App, StringComparison.Ordinal)).ToArray(),
        ActivityKind.Other => Segments.Where(item => item.App is string app && !topColors.ContainsKey(app)).ToArray(),
        ActivityKind.Gap => Segments.Where(item => item.App is null && item.GapReason == filter.Reason).ToArray(),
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
