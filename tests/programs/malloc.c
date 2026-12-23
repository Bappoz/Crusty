#include <stdio.h>
#include <stdlib.h>
int main(){int *p=malloc(40); int i; for(i=0;i<10;i++) p[i]=i; int s=0; for(i=0;i<10;i++) s+=p[i]; printf("%d\n",s); free(p); return 0;}