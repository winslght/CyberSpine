using System.Globalization;
using Markdig;
using Markdig.Syntax;
using Markdig.Syntax.Inlines;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Documents;
using Microsoft.UI.Xaml.Media;

namespace CyberSpine.WinUI;

internal sealed class DialogueMessageBody(string source)
{
    private static readonly Lazy<MarkdownPipeline> Pipeline = new(() => new MarkdownPipelineBuilder()
        .UsePreciseSourceLocation()
        .UsePipeTables()
        .UseAutoLinks()
        .Build());

    private readonly FontFamily monospace = new("Consolas");

    internal static FrameworkElement Create(string text, bool renderMarkdown)
    {
        if (renderMarkdown)
        {
            try
            {
                var formatted = new DialogueMessageBody(text).Render();
                if (formatted is not null)
                    return formatted;
            }
            catch (Exception)
            {
                // Keep the entire reply visible if parsing or native text construction fails.
            }
        }

        return new TextBlock { Text = text, TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true };
    }

    private RichTextBlock? Render()
    {
        var document = Markdown.Parse(source, Pipeline.Value);
        // Reference definitions can be moved out of their original position by the parser.
        if (document.Count == 0 || document.Any(block => block is LinkReferenceDefinitionGroup))
            return null;

        var body = new RichTextBlock { TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true };
        foreach (var block in document)
            AddBlock(body, block, indent: 0, marker: null, spacing: 8);
        return body;
    }

    private void AddBlock(RichTextBlock body, Markdig.Syntax.Block block, double indent,
        string? marker, double spacing)
    {
        if (block is ListBlock list)
        {
            if (marker is not null)
                body.Blocks.Add(NewParagraph(indent, marker, spacing));
            AddList(body, list, indent + (marker is null ? 0 : 24), spacing);
            return;
        }

        var paragraph = NewParagraph(indent, marker, spacing);
        switch (block)
        {
            case HeadingBlock heading:
                paragraph.FontSize = Math.Max(16, 26 - heading.Level * 2);
                paragraph.FontWeight = FontWeights.SemiBold;
                AddInlines(paragraph.Inlines, heading.Inline);
                break;
            case ParagraphBlock text:
                AddInlines(paragraph.Inlines, text.Inline);
                break;
            case CodeBlock code:
                paragraph.Margin = new Thickness(indent + 12, spacing, 0, 0);
                paragraph.Inlines.Add(new Run { Text = code.Lines.ToString(), FontFamily = monospace });
                break;
            default:
                paragraph.Inlines.Add(new Run { Text = Original(block) });
                break;
        }
        body.Blocks.Add(paragraph);
    }

    private void AddList(RichTextBlock body, ListBlock list, double indent, double spacing)
    {
        var itemSpacing = list.IsLoose ? 8 : 2;
        var number = list.IsOrdered ? long.Parse(list.OrderedStart!, CultureInfo.InvariantCulture) : 0;
        foreach (ListItemBlock item in list)
        {
            var marker = list.IsOrdered
                ? (number++).ToString(CultureInfo.InvariantCulture) + "."
                : "•";
            if (item.Count == 0)
                body.Blocks.Add(NewParagraph(indent, marker, spacing));

            for (var index = 0; index < item.Count; index++)
            {
                var first = index == 0;
                AddBlock(body, item[index], first ? indent : indent + 24, first ? marker : null, spacing);
                spacing = itemSpacing;
            }
            spacing = itemSpacing;
        }
    }

    private static Paragraph NewParagraph(double indent, string? marker, double spacing)
    {
        var paragraph = new Paragraph { Margin = new Thickness(indent, spacing, 0, 0) };
        if (marker is not null)
            paragraph.Inlines.Add(new Run { Text = marker + "  " });
        return paragraph;
    }

    private void AddInlines(InlineCollection target, ContainerInline? inlines)
    {
        if (inlines is null)
            return;

        foreach (var inline in inlines)
        {
            target.Add(inline switch
            {
                LiteralInline literal => new Run { Text = literal.Content.ToString() },
                HtmlEntityInline entity => new Run { Text = entity.Transcoded.ToString() },
                CodeInline code => new Run { Text = code.Content, FontFamily = monospace },
                LineBreakInline => new LineBreak(),
                EmphasisInline emphasis => Emphasis(emphasis),
                LinkInline { IsImage: false } link when BrowserUri(link.Url) is Uri uri =>
                    WebLink(uri, link, Original(link)),
                AutolinkInline { IsEmail: false } link when BrowserUri(link.Url) is Uri uri =>
                    WebLink(uri, null, link.Url),
                _ => new Run { Text = Original(inline) },
            });
        }
    }

    private Span Emphasis(EmphasisInline emphasis)
    {
        Span span = emphasis.DelimiterCount == 2 ? new Bold() : new Italic();
        AddInlines(span.Inlines, emphasis);
        return span;
    }

    private Hyperlink WebLink(Uri uri, LinkInline? label, string defaultLabel)
    {
        var link = new Hyperlink { NavigateUri = uri };
        AddInlines(link.Inlines, label);
        if (link.Inlines.Count == 0)
            link.Inlines.Add(new Run { Text = defaultLabel });
        ToolTipService.SetToolTip(link, uri.AbsoluteUri);
        return link;
    }

    private static Uri? BrowserUri(string? destination) =>
        Uri.TryCreate(destination, UriKind.Absolute, out var uri)
        && uri.Scheme is "http" or "https"
        && uri.Host.Length > 0
        && uri.UserInfo.Length == 0
        && uri.IsWellFormedOriginalString()
            ? uri
            : null;

    private string Original(MarkdownObject node)
    {
        var span = node.Span;
        if (span.Start < 0 || span.End < span.Start || span.End >= source.Length)
            throw new InvalidOperationException("Markdown source span is invalid.");
        return source[span.Start..(span.End + 1)];
    }
}
