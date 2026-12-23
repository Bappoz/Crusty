#include <stdio.h>
#include <stdlib.h>
int main(){int *p=0; if(p && *p) return 1; int c=0; if(1 || (c=5)) {} printf("%d\n",c); return 0;}