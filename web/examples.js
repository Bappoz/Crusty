export const EXAMPLES = [
  {
    id: "mandelbrot",
    name: { pt: "Mandelbrot em texto", en: "Text Mandelbrot" },
    source: `#include <stdio.h>

#define WIDTH 64
#define HEIGHT 24
#define LIMIT 60

int escape(double cr, double ci) {
    double x = 0.0, y = 0.0;
    int n = 0;
    while (n < LIMIT && x * x + y * y < 4.0) {
        double next = x * x - y * y + cr;
        y = 2.0 * x * y + ci;
        x = next;
        n++;
    }
    return n;
}

int main() {
    char *shades = " .:-=+*#%@";
    for (int row = 0; row < HEIGHT; row++) {
        for (int col = 0; col < WIDTH; col++) {
            int n = escape(col * 3.2 / WIDTH - 2.3, row * 2.4 / HEIGHT - 1.2);
            putchar(shades[n * 9 / LIMIT]);
        }
        putchar('\\n');
    }
    return 0;
}
`,
  },
  {
    id: "invariant",
    name: { pt: "Laço com conta repetida", en: "Loop with repeated work" },
    source: `#include <stdio.h>

int square(int x) {
    return x * x;
}

// scale * scale não muda dentro do laço, e square é pequena:
// compare a aba "Código intermediário" em O0 e em O3.
int sum(int n, int scale) {
    int total = 0;
    for (int i = 0; i < n; i++) {
        int unused = i * 42;
        total += square(scale) + i * 8 + (3 + 4);
    }
    return total;
}

int main() {
    printf("%d\\n", sum(1000, 5));
    return 0;
}
`,
  },
  {
    id: "list",
    name: { pt: "Lista ligada", en: "Linked list" },
    source: `#include <stdio.h>
#include <stdlib.h>

typedef struct Node {
    int value;
    struct Node *next;
} Node;

Node *push(Node *head, int value) {
    Node *node = malloc(sizeof(Node));
    node->value = value;
    node->next = head;
    return node;
}

Node *reverse(Node *head) {
    Node *done = NULL;
    while (head) {
        Node *next = head->next;
        head->next = done;
        done = head;
        head = next;
    }
    return done;
}

void show(Node *head) {
    for (; head; head = head->next)
        printf("%d%s", head->value, head->next ? " -> " : "\\n");
}

int main() {
    Node *list = NULL;
    for (int i = 1; i <= 8; i++)
        list = push(list, i * i);
    show(list);
    list = reverse(list);
    show(list);
    while (list) {
        Node *next = list->next;
        free(list);
        list = next;
    }
    return 0;
}
`,
  },
  {
    id: "sort",
    name: { pt: "Ordenação rápida", en: "Quicksort" },
    source: `#include <stdio.h>

unsigned int state = 2026;

int random_below(int limit) {
    state = state * 1103515245 + 12345;
    return (state >> 16) % limit;
}

void swap(int *a, int *b) {
    int t = *a;
    *a = *b;
    *b = t;
}

void sort(int *v, int n) {
    if (n < 2) return;
    int pivot = v[n / 2], left = 0, right = n - 1;
    while (left <= right) {
        while (v[left] < pivot) left++;
        while (v[right] > pivot) right--;
        if (left <= right) swap(&v[left++], &v[right--]);
    }
    sort(v, right + 1);
    sort(v + left, n - left);
}

int main() {
    int v[24];
    for (int i = 0; i < 24; i++) v[i] = random_below(100);
    for (int i = 0; i < 24; i++) printf("%2d ", v[i]);
    printf("\\n");
    sort(v, 24);
    for (int i = 0; i < 24; i++) printf("%2d ", v[i]);
    printf("\\n");
    return 0;
}
`,
  },
  {
    id: "errors",
    name: { pt: "Programa com erros", en: "Program with mistakes" },
    source: `#include <stdio.h>

int area(int width, int height) {
    return width * height;
}

int main() {
    const int side = 4;
    side = 5;
    int total = area(side);
    printf("%d\\n", totl);
    return 0;
}
`,
  },
];
