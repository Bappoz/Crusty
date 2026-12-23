#include <stdio.h>
#include <stdlib.h>
int main(){int x=1; {int x=2; x=x+1;} printf("%d\n",x); return 0;}