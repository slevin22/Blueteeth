/*
 * Reading the keyboard, or a followed file, on Linux. Included by ../pc_stdin.c only, which takes the lines apart.
 */

#include <fcntl.h>
#include <unistd.h>

static btstack_data_source_t  pc_stdin_source;
static btstack_timer_source_t pc_stdin_follow_timer;
static int                    pc_stdin_follow_file_fd = -1;
static bool                   pc_stdin_started;

static void pc_stdin_on_input(btstack_data_source_t *source, btstack_data_source_callback_type_t type)
{
    (void)type;
    char    chunk[PC_STDIN_CHUNK];
    ssize_t length = read(STDIN_FILENO, chunk, sizeof chunk);
    if (length <= 0) {
        btstack_run_loop_remove_data_source(source); // closed, or no input at all: stop reading and keep running
        return;
    }
    for (ssize_t i = 0; i < length; i++) {
        pc_stdin_take(chunk[i]);
    }
}

static void pc_stdin_on_follow(btstack_timer_source_t *timer)
{
    char    chunk[PC_STDIN_CHUNK];
    ssize_t length;
    while ((length = read(pc_stdin_follow_file_fd, chunk, sizeof chunk)) > 0) {
        for (ssize_t i = 0; i < length; i++) {
            pc_stdin_take(chunk[i]);
        }
    }
    btstack_run_loop_set_timer(timer, PC_STDIN_FOLLOW_MS);
    btstack_run_loop_add_timer(timer);
}

bool pc_stdin_is_console(void)
{
    return isatty(STDIN_FILENO) != 0;
}

static void pc_stdin_start(void)
{
    if (pc_stdin_started) {
        return;
    }
    pc_stdin_started = true;
    if (pc_stdin_follow_path[0] != '\0') {
        pc_stdin_follow_file_fd = open(pc_stdin_follow_path, O_RDONLY | O_CREAT | O_CLOEXEC, S_IRUSR | S_IWUSR);
        if (pc_stdin_follow_file_fd >= 0) {
            btstack_run_loop_set_timer_handler(&pc_stdin_follow_timer, &pc_stdin_on_follow);
            btstack_run_loop_set_timer(&pc_stdin_follow_timer, PC_STDIN_FOLLOW_MS);
            btstack_run_loop_add_timer(&pc_stdin_follow_timer);
        }
        return;
    }
    btstack_run_loop_set_data_source_fd(&pc_stdin_source, STDIN_FILENO);
    btstack_run_loop_set_data_source_handler(&pc_stdin_source, &pc_stdin_on_input);
    btstack_run_loop_enable_data_source_callbacks(&pc_stdin_source, DATA_SOURCE_CALLBACK_READ);
    btstack_run_loop_add_data_source(&pc_stdin_source);
}
