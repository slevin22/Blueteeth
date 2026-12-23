/*
 * Reading the keyboard, or a followed file, on Windows. Included by pc_stdin.c only, which takes the lines apart.
 */

static btstack_data_source_t pc_stdin_source;
static HANDLE                pc_stdin_processed; // set by the run loop when it has taken the chunk
static HANDLE                pc_stdin_thread;
static char                  pc_stdin_chunk[PC_STDIN_CHUNK];
static DWORD                 pc_stdin_chunk_length;
static bool                  pc_stdin_ended;

// On the run loop.
static void pc_stdin_process(btstack_data_source_t *source, btstack_data_source_callback_type_t type)
{
    (void)source;
    (void)type;
    for (DWORD i = 0; i < pc_stdin_chunk_length; i++) {
        pc_stdin_take(pc_stdin_chunk[i]);
    }
    pc_stdin_chunk_length = 0;
    if (!pc_stdin_ended) {
        SetEvent(pc_stdin_processed);
    }
}

// On the reader thread.
static DWORD WINAPI pc_stdin_reader(LPVOID unused)
{
    (void)unused;
    HANDLE input = GetStdHandle(STD_INPUT_HANDLE);
    if (pc_stdin_follow_path[0] != '\0') {
        input = CreateFileA(pc_stdin_follow_path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, NULL,
                            OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    }
    for (;;) {
        DWORD length = 0;
        bool  read   = ReadFile(input, pc_stdin_chunk, sizeof pc_stdin_chunk, &length, NULL);
        if (read && length == 0 && pc_stdin_follow_path[0] != '\0') {
            Sleep(PC_STDIN_FOLLOW_MS); // end of the file so far: wait for more
            continue;
        }
        if (!read || length == 0) {
            pc_stdin_ended = true; // closed, or no input at all: stop reading and keep running
            return 0;
        }
        pc_stdin_chunk_length = length;
        SignalObjectAndWait(pc_stdin_source.source.handle, pc_stdin_processed, INFINITE, FALSE);
    }
}

bool pc_stdin_is_console(void)
{
    DWORD mode;
    return GetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), &mode) != 0;
}

static void pc_stdin_start(void)
{
    if (pc_stdin_thread != NULL) {
        return;
    }
    pc_stdin_source.source.handle = CreateEvent(NULL, FALSE, FALSE, NULL);
    pc_stdin_processed            = CreateEvent(NULL, FALSE, FALSE, NULL);
    btstack_run_loop_enable_data_source_callbacks(&pc_stdin_source, DATA_SOURCE_CALLBACK_READ);
    btstack_run_loop_set_data_source_handler(&pc_stdin_source, &pc_stdin_process);
    btstack_run_loop_add_data_source(&pc_stdin_source);
    pc_stdin_thread = CreateThread(NULL, 0, &pc_stdin_reader, NULL, 0, NULL);
}
