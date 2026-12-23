#include <stdio.h>
#include <stdlib.h>
struct N{int v; struct N *next;}; int main(){struct N a; struct N b; a.v=1; b.v=2; a.next=&b; b.next=0; int s=0; struct N *p=&a; while(p){s+=p->v; p=p->next;} printf("%d\n",s); return 0;}