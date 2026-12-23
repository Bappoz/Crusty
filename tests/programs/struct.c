#include <stdio.h>
#include <stdlib.h>
struct P{int x; int y; char c;}; int main(){struct P p; p.y=7; p.x=5; p.c=65; printf("%d %d %c\n",p.x,p.y,p.c); struct P *q=&p; q->x=9; printf("%d %d\n",p.x,p.y); return 0;}