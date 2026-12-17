using Microsoft.UI.Dispatching;
using System.IO;
using System.IO.Pipes;
using System.Runtime.InteropServices;

namespace CyberSpine.WinUI;

// AppInstance elects the owner. The pipe acknowledges a real action on its
// dispatcher, since an SDK redirect can complete without a window to raise.
internal sealed partial class WindowActivation
{
    private readonly CancellationTokenSource stopping = new();
    private readonly Task listener;

    internal WindowActivation(DispatcherQueue queue, Func<bool> activate)
    {
        listener = Task.Run(() => ListenAsync(queue, activate, stopping.Token));
    }

    internal async Task StopAsync()
    {
        stopping.Cancel();
        await listener.ConfigureAwait(false);
        stopping.Dispose();
    }

    private static string Name(uint pid) => $"CyberSpine.WinUI.WindowActivation.{pid}";

    internal static async Task<bool> TryActivateAsync(uint pid, CancellationToken canceled)
    {
        using var pipe = new NamedPipeClientStream(".", Name(pid), PipeDirection.InOut,
            PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
        try
        {
            await pipe.ConnectAsync(150, canceled).ConfigureAwait(false);
            AllowSetForegroundWindow(pid);
            await pipe.WriteAsync(new byte[] { 1 }, canceled).ConfigureAwait(false);
            var reply = new byte[1];
            return await pipe.ReadAsync(reply, canceled).ConfigureAwait(false) == 1 && reply[0] == 1;
        }
        catch (Exception error) when (error is TimeoutException or IOException or UnauthorizedAccessException)
        {
            // The former owner may be closing, starting, or from an older package.
            return false;
        }
    }

    private static async Task ListenAsync(DispatcherQueue queue, Func<bool> activate, CancellationToken canceled)
    {
        try
        {
            using var pipe = new NamedPipeServerStream(Name((uint)Environment.ProcessId),
                PipeDirection.InOut, 1, PipeTransmissionMode.Byte,
                PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly | PipeOptions.FirstPipeInstance);
            while (!canceled.IsCancellationRequested)
            {
                await pipe.WaitForConnectionAsync(canceled).ConfigureAwait(false);
                using var request = CancellationTokenSource.CreateLinkedTokenSource(canceled);
                request.CancelAfter(TimeSpan.FromSeconds(2));
                var token = request.Token;
                try
                {
                    var buffer = new byte[1];
                    if (await pipe.ReadAsync(buffer, token).ConfigureAwait(false) != 1 || buffer[0] != 1)
                        continue;

                    var shown = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
                    if (queue.TryEnqueue(() => shown.SetResult(!token.IsCancellationRequested && activate()))
                        && await shown.Task.WaitAsync(token).ConfigureAwait(false))
                    {
                        await pipe.WriteAsync(buffer, token).ConfigureAwait(false);
                        // Let the client read the reply and close its handle before
                        // disconnecting, which would discard any unread data.
                        await pipe.ReadAsync(buffer, token).ConfigureAwait(false);
                    }
                }
                catch (IOException)
                {
                    // The launch process disconnected.
                }
                catch (OperationCanceledException) when (token.IsCancellationRequested)
                {
                }
                finally
                {
                    pipe.Disconnect();
                }
            }
        }
        catch (OperationCanceledException) when (canceled.IsCancellationRequested)
        {
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            // The owner can still use its window. A second launch will report
            // an activation failure if the pipe could not be created.
        }
    }

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool AllowSetForegroundWindow(uint processId);
}
